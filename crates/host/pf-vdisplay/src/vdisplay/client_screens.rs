//! A client's screens on the host's desktop, arranged as its own monitors sit. Pure: no I/O.
//!
//! A client describes each further screen by where it sits beside its screen 0, in screen 0's
//! picture pixels, and by its own mode. A newer client also sends the screen's area, both
//! edges; for one that does not, a screen's size in screen 0's pixels comes from the near edge
//! of the screen beyond it. A host shows each screen at its own scale, so a plain conversion at
//! screen 0's ratio overlaps or gaps a screen past another one. Client OSes keep their monitors
//! touching, so each screen is placed flush against the screen it touches, outward from
//! screen 0.

use crate::layout::Placement;
/// A screen's rect: what [`ScreenAsk::area`] holds.
pub use crate::layout::Rect;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Each device's newest screen list (fingerprint hex), screen 0 first, as its session last
/// named it. The Linux registry arranges the device's displays from it.
static NOTED: Mutex<BTreeMap<String, Arc<[ScreenAsk]>>> = Mutex::new(BTreeMap::new());

/// Note device `fp`'s screen list in index order, whatever order the session holds it in: a
/// session that restarts its screens lists them in build order. A list without screen 0
/// forgets the device's screen list: that session shows one screen.
pub fn note(fp: [u8; 32], asks: &[ScreenAsk]) {
    let mut asks = asks.to_vec();
    asks.sort_by_key(|a| a.index);
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    if asks.first().is_some_and(|a| a.index == 0) {
        noted.insert(hex::encode(fp), asks.into());
    } else {
        noted.remove(&hex::encode(fp));
    }
}

/// Device `fp`'s noted screen list (fingerprint hex).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn noted(fp: &str) -> Option<Arc<[ScreenAsk]>> {
    NOTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(fp)
        .cloned()
}

/// Two edges this close, in screen 0's pixels, touch. The clients round each edge once.
const TOUCH: f64 = 2.0;
/// No real desktop reaches this far from its origin. Below it every sum here fits an `i32`.
const FAR: i32 = 1 << 24;

/// One of a client's screens as it asks for it: `x`, `y` place it beside screen 0 in screen 0's
/// picture pixels, and `w`, `h` are its own mode. A screen wholly left of (above) screen 0 gives
/// its right (bottom) edge less its own width (height), as the clients send it. `index` is the
/// client's number for the screen; placement reads only the list's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenAsk {
    pub index: u8,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    /// Where the screen sits, both edges, in screen 0's picture pixels with screen 0's top-left
    /// at the origin. `None` from a client that sends only the record.
    pub area: Option<Rect>,
    /// The size the screen's picture has on the client's glass, in millimetres.
    pub panel_mm: Option<(u16, u16)>,
}

/// A screen's rect in screen 0's picture pixels, screen 0 at the origin.
#[derive(Clone, Copy, Debug)]
struct Wire {
    l: f64,
    t: f64,
    r: f64,
    b: f64,
    /// Which edge the client sent on each axis: the left (top) one, else the right (bottom) one.
    sent_left: bool,
    sent_top: bool,
    /// The client sent both edges ([`ScreenAsk::area`]).
    both: bool,
}

/// `a`'s area when the client sent one a desktop can hold.
fn area_of(a: &ScreenAsk) -> Option<Rect> {
    let fits = |v: i32| v.unsigned_abs() < FAR.unsigned_abs();
    a.area
        .filter(|r| r.w > 0 && r.h > 0 && [r.x, r.y, r.w, r.h].into_iter().all(fits))
}

impl Wire {
    /// Which edge `a`'s record gives on each axis: `(left, top)`. A record that reaches back
    /// past screen 0's left edge reads as a screen wholly left of it, unless the screen sits
    /// flush above or below screen 0: then it shares screen 0's columns, its `x` is its left
    /// edge, and it reaches past screen 0's left edge. Likewise for rows. Elsewhere a screen
    /// less dense than screen 0 far to the left reads as wholly left; the record cannot tell
    /// the two apart.
    fn sent(a: &ScreenAsk, first: &ScreenAsk) -> (bool, bool) {
        let (x, y) = (
            f64::from(a.x) - f64::from(first.x),
            f64::from(a.y) - f64::from(first.y),
        );
        let (w, h) = (f64::from(a.w.max(1)), f64::from(a.h.max(1)));
        let (w0, h0) = (f64::from(first.w.max(1)), f64::from(first.h.max(1)));
        let near = |a: f64, b: f64| (a - b).abs() <= TOUCH;
        let (back_x, back_y) = (x + w <= 0.0, y + h <= 0.0);
        let on_row = if back_x {
            near(x + w, 0.0)
        } else {
            near(x, w0)
        };
        let on_column = if back_y {
            near(y + h, 0.0)
        } else {
            near(y, h0)
        };
        (
            !back_x || (on_column && !on_row),
            !back_y || (on_row && !on_column),
        )
    }

    /// `a` where its area puts it, else at `f` times its own mode, its record giving the edges
    /// [`Self::sent`] reads.
    fn of(a: &ScreenAsk, first: &ScreenAsk, f: f64) -> Wire {
        if let Some(r) = area_of(a) {
            let (l, t) = (f64::from(r.x), f64::from(r.y));
            return Wire {
                l,
                t,
                r: l + f64::from(r.w),
                b: t + f64::from(r.h),
                sent_left: true,
                sent_top: true,
                both: true,
            };
        }
        let (sent_left, sent_top) = Self::sent(a, first);
        let (x, y) = (
            f64::from(a.x) - f64::from(first.x),
            f64::from(a.y) - f64::from(first.y),
        );
        let (w, h) = (f64::from(a.w.max(1)), f64::from(a.h.max(1)));
        let (back_x, back_y) = (x + w <= 0.0, y + h <= 0.0);
        // Reaching past screen 0's edge by more than a touch.
        let past = |d: f64, len: f64| (2.0 * TOUCH + 1.0 - d) / len;
        let k = match (sent_left && back_x, sent_top && back_y) {
            (true, _) => f.max(past(x, w)),
            (_, true) => f.max(past(y, h)),
            _ => f,
        };
        let (l, r) = if sent_left {
            (x, x + w * k)
        } else {
            (x + w - w * k, x + w)
        };
        let (t, b) = if sent_top {
            (y, y + h * k)
        } else {
            (y + h - h * k, y + h)
        };
        Wire {
            l,
            t,
            r,
            b,
            sent_left,
            sent_top,
            both: false,
        }
    }

    fn overlap_x(&self, o: &Wire) -> f64 {
        self.r.min(o.r) - self.l.max(o.l)
    }

    fn overlap_y(&self, o: &Wire) -> f64 {
        self.b.min(o.b) - self.t.max(o.t)
    }
}

/// Each screen's [`Wire`] at its factor in `f`.
fn wires(asks: &[ScreenAsk], f: &[f64]) -> Vec<Wire> {
    (asks.iter().zip(f))
        .map(|(a, f)| Wire::of(a, &asks[0], *f))
        .collect()
}

/// Each screen's size in screen 0's pixels over its own mode. Screen 0's factor is 1 by
/// definition. When screen B lies past screen A's edge on the client, B's factor is the one
/// that puts B flush against that edge. It counts only if, at that size, A and B still share a
/// row (column); the smallest that does wins, as two of a client's screens never overlap. A
/// screen with no such factor keeps 1, as dense as screen 0; one with an area needs none.
fn factors(asks: &[ScreenAsk]) -> Vec<f64> {
    let mut f = vec![1.0; asks.len()];
    // Each round sharpens the rows and columns the next one reads.
    for _ in 0..3 {
        let wire = wires(asks, &f);
        let mut next = f.clone();
        for (i, a) in asks.iter().enumerate().skip(1) {
            if area_of(a).is_some() {
                continue;
            }
            let me = &wire[i];
            let mut best: Option<f64> = None;
            for (j, o) in wire.iter().enumerate() {
                if j == i {
                    continue;
                }
                let exact_l = j == 0 || o.both || o.sent_left;
                let exact_r = j == 0 || o.both || !o.sent_left;
                let exact_t = j == 0 || o.both || o.sent_top;
                let exact_b = j == 0 || o.both || !o.sent_top;
                let across = if me.sent_left && exact_l && o.l > me.l + TOUCH {
                    Some(o.l - me.l)
                } else if !me.sent_left && exact_r && o.r < me.r - TOUCH {
                    Some(me.r - o.r)
                } else {
                    None
                };
                let down = if me.sent_top && exact_t && o.t > me.t + TOUCH {
                    Some(o.t - me.t)
                } else if !me.sent_top && exact_b && o.b < me.b - TOUCH {
                    Some(me.b - o.b)
                } else {
                    None
                };
                let by_w = across.map(|s| (s / f64::from(a.w.max(1)), true));
                let by_h = down.map(|s| (s / f64::from(a.h.max(1)), false));
                for (k, row) in by_w.into_iter().chain(by_h) {
                    // A neighbour that would make a screen five times denser or sparser is not
                    // flush with it.
                    if !(0.2..=5.0).contains(&k) {
                        continue;
                    }
                    let sized = Wire::of(a, &asks[0], k);
                    let shared = if row {
                        sized.overlap_y(o)
                    } else {
                        sized.overlap_x(o)
                    };
                    if shared > TOUCH {
                        best = Some(best.map_or(k, |b: f64| b.min(k)));
                    }
                }
            }
            if let Some(k) = best {
                next[i] = k;
            }
        }
        f = next;
    }
    f
}

/// Which side of `p` the screen `c` touches, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Right,
    Left,
    Below,
    Above,
}

fn touches(p: &Wire, c: &Wire) -> Option<Side> {
    let flush = |a: f64, b: f64| (a - b).abs() <= TOUCH;
    if p.overlap_y(c) > TOUCH {
        if flush(p.r, c.l) {
            return Some(Side::Right);
        }
        if flush(p.l, c.r) {
            return Some(Side::Left);
        }
    }
    if p.overlap_x(c) > TOUCH {
        if flush(p.b, c.t) {
            return Some(Side::Below);
        }
        if flush(p.t, c.b) {
            return Some(Side::Above);
        }
    }
    None
}

/// Breadth-first from screen 0 over touching screens, ties by position in `asks`: each entry is
/// a screen and the one it is placed against. Screens nothing reaches come last, unparented.
fn walk(wire: &[Wire]) -> Vec<(usize, Option<(usize, Side)>)> {
    let mut seen = vec![false; wire.len()];
    let mut order: Vec<(usize, Option<(usize, Side)>)> = Vec::new();
    let mut queue = std::collections::VecDeque::from([0usize]);
    seen[0] = true;
    while let Some(p) = queue.pop_front() {
        for c in 0..wire.len() {
            if seen[c] {
                continue;
            }
            if let Some(side) = touches(&wire[p], &wire[c]) {
                seen[c] = true;
                order.push((c, Some((p, side))));
                queue.push_back(c);
            }
        }
    }
    order.extend((0..wire.len()).filter(|&c| !seen[c]).map(|c| (c, None)));
    order
}

/// The order to build a client's further screens in, as positions in `asks` (which starts with
/// screen 0, left out here): outward from screen 0, so the screen each one is placed against
/// already stands.
pub fn screen_order(asks: &[ScreenAsk]) -> Vec<usize> {
    if asks.is_empty() {
        return Vec::new();
    }
    let f = factors(asks);
    walk(&wires(asks, &f)).into_iter().map(|(c, _)| c).collect()
}

/// Do two rects share more than a unit on both axes? Rounding leaves neighbours a unit apart.
fn clash(a: Rect, b: Rect) -> bool {
    let x = a.x.saturating_add(a.w).min(b.x.saturating_add(b.w)) - a.x.max(b.x);
    let y = a.y.saturating_add(a.h).min(b.y.saturating_add(b.h)) - a.y.max(b.y);
    x > 1 && y > 1
}

fn free(c: Rect, taken: &[Rect]) -> bool {
    taken.iter().all(|t| !clash(c, *t))
}

/// Does `r` keep its side of each placed screen it touches on the client?
fn keeps(r: Rect, sides: &[(Rect, Side)]) -> bool {
    sides.iter().all(|(q, side)| match side {
        Side::Right => r.x >= q.x + q.w - 1,
        Side::Left => r.x + r.w <= q.x + 1,
        Side::Below => r.y >= q.y + q.h - 1,
        Side::Above => r.y + r.h <= q.y + 1,
    })
}

/// `d` screen-0 pixels of a screen `wire` long that is `desk` units long on the desktop.
fn along(d: f64, desk: i32, wire: f64) -> i32 {
    ((d * f64::from(desk) / wire.max(1.0) + 1e-6).floor() as i32).clamp(-FAR, FAR)
}

/// One screen of a client's list as the desktop has it, for [`place_screens`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    /// Not built: placed nowhere.
    Unbuilt,
    /// Built at this desktop size, to be placed.
    Size(i32, i32),
    /// Stays at this rect. Screen 0 always does.
    At(Rect),
}

/// Desktop rects for a client's screens: `asks` (screen 0 first), the [`Spot`] of each screen
/// (screen 0's spot is always a [`Spot::At`]), and the rects of everything else on the desktop
/// (`others`).
/// Each screen to place sits flush against the one it touches on the client, outward from
/// screen 0; along that edge its offset converts at that screen's own ratio. One that would
/// overlap, or land on the wrong side of a screen it touches on the client, slides along the
/// edge, else steps away. One that touches no placed screen converts at screen 0's ratio and
/// is pushed clear. A screen [`Spot::At`] a rect answers that rect; an unbuilt one `None`.
pub(crate) fn place_screens(
    asks: &[ScreenAsk],
    spots: &[Spot],
    others: &[Rect],
) -> Vec<Option<Placement>> {
    place_sized(asks, &factors(asks), spots, others)
}

/// [`place_screens`] with each screen's size in screen 0's pixels over its own mode given.
fn place_sized(
    asks: &[ScreenAsk],
    f: &[f64],
    spots: &[Spot],
    others: &[Rect],
) -> Vec<Option<Placement>> {
    let n = asks.len();
    let spot = |c: usize| spots.get(c).copied().unwrap_or(Spot::Unbuilt);
    let near = |v: i32| v.unsigned_abs() < FAR as u32;
    let sane = |r: &Rect| [r.x, r.y, r.w, r.h].into_iter().all(near);
    let sane_spot = |s: &Spot| match s {
        Spot::Unbuilt => true,
        Spot::Size(w, h) => near(*w) && near(*h),
        Spot::At(r) => sane(r),
    };
    let (Some(Spot::At(first)), true) = (spots.first(), spots.iter().all(sane_spot)) else {
        return vec![None; n];
    };
    let first = *first;
    if n == 0 || !others.iter().all(sane) {
        return vec![None; n];
    }
    let mut out: Vec<Option<Rect>> = (0..n)
        .map(|c| match spot(c) {
            Spot::At(r) => Some(r),
            _ => None,
        })
        .collect();
    let wire = wires(asks, f);
    let mut taken: Vec<Rect> = others.to_vec();
    taken.extend(out.iter().flatten());
    for (c, parent) in walk(&wire) {
        let Spot::Size(w, h) = spot(c) else {
            continue;
        };
        // Each placed screen this one touches on the client, and which side of it this one is on.
        let sides: Vec<(usize, Side)> = (0..n)
            .filter(|&q| q != c && out[q].is_some())
            .filter_map(|q| Some((q, touches(&wire[q], &wire[c])?)))
            .collect();
        // Against the screen the walk reached it from; that one unbuilt, any placed one it touches.
        let anchor = parent
            .filter(|(p, _)| out[*p].is_some())
            .or(sides.first().copied());
        let kept: Vec<(Rect, Side)> = sides
            .iter()
            .filter_map(|(q, s)| Some((out[*q]?, *s)))
            .collect();
        let rect = match anchor {
            Some((p, side)) => {
                let p_rect = out[p].unwrap_or(first);
                beside(p_rect, &wire[p], &wire[c], side, (w, h), &taken, &kept)
            }
            None => alone(first, &wire, c, (w, h), &taken, &out),
        };
        let rect = match parent {
            None => meet(rect, &taken, &out),
            Some(_) => rect,
        };
        let rect = if free(rect, &taken) {
            rect
        } else {
            past_everything(rect, &taken)
        };
        taken.push(rect);
        out[c] = Some(rect);
    }
    out.into_iter()
        .map(|r| r.map(|r| Placement { x: r.x, y: r.y }))
        .collect()
}

/// Flush against `p` on `side`, offset along that edge as on the client. When that spot is
/// taken or on the wrong side of a screen in `sides`, slid along the edge, else stepped away.
fn beside(
    p: Rect,
    pw: &Wire,
    cw: &Wire,
    side: Side,
    (w, h): (i32, i32),
    taken: &[Rect],
    sides: &[(Rect, Side)],
) -> Rect {
    let horizontal = matches!(side, Side::Right | Side::Left);
    let rect = |along_at: i32, across_at: i32| {
        if horizontal {
            Rect {
                x: across_at,
                y: along_at,
                w,
                h,
            }
        } else {
            Rect {
                x: along_at,
                y: across_at,
                w,
                h,
            }
        }
    };
    // Where `c` starts along the shared edge, measured between the edges each record gives:
    // a screen wholly left of or above screen 0 gives its far one.
    let start_on = |(p_at, p_len): (i32, i32), p: (f64, f64, bool), c: (f64, f64, bool), len| {
        let ((p_lo, p_hi, p_sent), (c_lo, c_hi, c_sent)) = (p, c);
        let (from, at) = if p_sent {
            (p_lo, p_at)
        } else {
            (p_hi, p_at + p_len)
        };
        let edge = at + along(if c_sent { c_lo } else { c_hi } - from, p_len, p_hi - p_lo);
        if c_sent {
            edge
        } else {
            edge - len
        }
    };
    let down = start_on(
        (p.y, p.h),
        (pw.t, pw.b, pw.sent_top),
        (cw.t, cw.b, cw.sent_top),
        h,
    );
    let over = start_on(
        (p.x, p.w),
        (pw.l, pw.r, pw.sent_left),
        (cw.l, cw.r, cw.sent_left),
        w,
    );
    let (across, start, len, p_start, p_len, own_len) = match side {
        Side::Right => (p.x + p.w, down, h, p.y, p.h, w),
        Side::Left => (p.x - w, down, h, p.y, p.h, w),
        Side::Below => (p.y + p.h, over, w, p.x, p.w, h),
        Side::Above => (p.y - h, over, w, p.x, p.w, h),
    };
    // Still sharing an edge with `p`: a screen shown smaller than on the client can fall off it.
    let (lo, hi) = (p_start - len + 1, p_start + p_len - 1);
    let start = start.clamp(lo, hi.max(lo));
    let fits = |r: Rect| free(r, taken) && keeps(r, sides);
    let ideal = rect(start, across);
    if fits(ideal) {
        return ideal;
    }
    // Slide: every spot just clear of a taken rect, still sharing an edge with `p`.
    let mut spots: Vec<i32> = taken
        .iter()
        .flat_map(|t| {
            let (t_start, t_len) = if horizontal { (t.y, t.h) } else { (t.x, t.w) };
            [t_start + t_len, t_start - len]
        })
        .filter(|s| (lo..=hi).contains(s))
        .collect();
    spots.sort_by_key(|s| ((*s - start).abs(), *s));
    if let Some(s) = spots.into_iter().find(|s| fits(rect(*s, across))) {
        return rect(s, across);
    }
    // Step away from `p` until clear.
    let mut at = across;
    for _ in 0..taken.len() + 1 {
        let here = rect(start, at);
        let Some(t) = taken.iter().find(|t| clash(here, **t)) else {
            return here;
        };
        at = match side {
            Side::Right => t.x + t.w,
            Side::Left => t.x - own_len,
            Side::Below => t.y + t.h,
            Side::Above => t.y - own_len,
        };
    }
    rect(start, at)
}

/// A screen that touches no placed screen: its client spot at screen 0's ratio, pushed past
/// whatever it lands on on the side it lies on.
fn alone(
    first: Rect,
    wire: &[Wire],
    c: usize,
    (w, h): (i32, i32),
    taken: &[Rect],
    out: &[Option<Rect>],
) -> Rect {
    let w0 = &wire[0];
    let me = &wire[c];
    let mut rect = Rect {
        x: first.x + along(me.l, first.w, w0.r - w0.l),
        y: first.y + along(me.t, first.h, w0.b - w0.t),
        w,
        h,
    };
    for _ in 0..taken.len() + 1 {
        let Some(t) = taken.iter().find(|t| clash(rect, **t)).copied() else {
            return rect;
        };
        // The side of the hit screen this screen lies on, as the client has them; past the hit
        // screen's right edge when it is no screen of this client or the two overlap there too.
        let hit = out.iter().position(|o| *o == Some(t)).map(|i| &wire[i]);
        match hit {
            Some(o) if me.r <= o.l + TOUCH => rect.x = t.x - w,
            Some(o) if me.t >= o.b - TOUCH => rect.y = t.y + t.h,
            Some(o) if me.b <= o.t + TOUCH => rect.y = t.y - h,
            _ => rect.x = t.x + t.w,
        }
    }
    rect
}

/// `rect` for a screen nothing reaches on the client, as read, when it touches nothing here
/// either: it meets the nearest of its client's placed screens. Client OSes keep their
/// monitors touching, so such a screen is one whose size the records misled.
fn meet(rect: Rect, taken: &[Rect], out: &[Option<Rect>]) -> Rect {
    if taken.iter().any(|t| reach(rect, *t) == (0, 0)) {
        return rect;
    }
    (out.iter().flatten())
        .map(|t| reach(rect, *t))
        .min_by_key(|(dx, dy)| dx.abs() + dy.abs())
        .map(|(dx, dy)| Rect {
            x: rect.x + dx,
            y: rect.y + dy,
            ..rect
        })
        .filter(|r| free(*r, taken))
        .unwrap_or(rect)
}

/// How far `r` moves on each axis to meet `t`: 0 where their spans meet already.
fn reach(r: Rect, t: Rect) -> (i32, i32) {
    let gap = |a: i32, a_len: i32, b: i32, b_len: i32| {
        if a > b + b_len {
            b + b_len - a
        } else if a + a_len < b {
            b - (a + a_len)
        } else {
            0
        }
    };
    (gap(r.x, r.w, t.x, t.w), gap(r.y, r.h, t.y, t.h))
}

/// Right of everything, at `rect`'s height: the last resort that never overlaps.
fn past_everything(rect: Rect, taken: &[Rect]) -> Rect {
    let x = taken
        .iter()
        .map(|t| t.x.saturating_add(t.w))
        .max()
        .unwrap_or(0);
    Rect { x, ..rect }
}

/// A further screen's record, as the display that shows it holds it.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) struct Beside<'a> {
    /// The device whose first screen this one sits beside.
    pub anchor: Option<[u8; 32]>,
    /// The client's number for this screen, in `asks`.
    pub index: u8,
    /// That client's list, screen 0 first.
    pub asks: &'a [ScreenAsk],
}

/// A display in a desktop's group, as [`place_groups`] reads it.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) struct Shown<'a> {
    /// Where the layout puts it, at its desktop size.
    pub rect: Rect,
    /// The identity it was made for: the device's own identity for a device's first screen.
    pub fp: Option<[u8; 32]>,
    /// The console pins it: it stays where the layout puts it.
    pub pinned: bool,
    /// Set for a further screen.
    pub beside: Option<Beside<'a>>,
}

/// A new origin for each further screen in `shown`, beside its device's first screen as the
/// client's monitors sit ([`place_screens`]), clear of everything else; `None` for the rest,
/// for a pinned one, and for a further screen whose first screen or record is not there.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn place_groups(shown: &[Shown]) -> Vec<Option<Placement>> {
    let n = shown.len();
    let first_of = |anchor: Option<[u8; 32]>| {
        (0..n).find(|&k| shown[k].beside.is_none() && shown[k].fp == anchor)
    };
    // Where in its client's list each further screen sits, when its group can place it.
    let at: Vec<Option<usize>> = shown
        .iter()
        .map(|s| {
            let b = s.beside.as_ref().filter(|_| !s.pinned)?;
            first_of(b.anchor)?;
            b.asks
                .iter()
                .position(|a| a.index == b.index)
                .filter(|&i| i != 0)
        })
        .collect();
    let mut out: Vec<Option<Placement>> = vec![None; n];
    let mut done: Vec<Option<[u8; 32]>> = Vec::new();
    for k in 0..n {
        let Some(b) = shown[k].beside.as_ref().filter(|_| at[k].is_some()) else {
            continue;
        };
        if done.contains(&b.anchor) {
            continue;
        }
        done.push(b.anchor);
        let Some(j) = first_of(b.anchor) else {
            continue;
        };
        let group: Vec<usize> = (0..n)
            .filter(|&m| at[m].is_some())
            .filter(|&m| {
                shown[m]
                    .beside
                    .as_ref()
                    .is_some_and(|o| o.anchor == b.anchor)
            })
            .collect();
        // Each member's place in this group's list.
        let pos = |m: usize| {
            let index = shown[m].beside.as_ref()?.index;
            b.asks
                .iter()
                .position(|a| a.index == index)
                .filter(|&i| i != 0)
        };
        let mut spots = vec![Spot::Unbuilt; b.asks.len()];
        spots[0] = Spot::At(shown[j].rect);
        for &m in &group {
            if let Some(spot) = pos(m).and_then(|i| spots.get_mut(i)) {
                *spot = Spot::Size(shown[m].rect.w, shown[m].rect.h);
            }
        }
        // Everything else where it stands now; a later group's screens move after this one.
        let others: Vec<Rect> = (0..n)
            .filter(|&m| m != j && !group.contains(&m))
            .filter_map(|m| match (out[m], at[m]) {
                (Some(p), _) => Some(Rect {
                    x: p.x,
                    y: p.y,
                    ..shown[m].rect
                }),
                (None, Some(_)) => None,
                (None, None) => Some(shown[m].rect),
            })
            .collect();
        let placed = place_screens(b.asks, &spots, &others);
        for &m in &group {
            out[m] = pos(m).and_then(|i| placed.get(i).copied().flatten());
        }
    }
    out
}

#[cfg(test)]
#[path = "client_screens_tests.rs"]
mod tests;
