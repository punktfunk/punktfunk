//! Where each display of a desktop's group goes in one arrangement pass. The plan is pure:
//! [`pass`] reads the desktop, asks [`sighted_plan`], and moves what it answers. Nothing outside
//! this module asks the plan or the placing rule ([`client_screens`]) but through the pass.
//!
//! A member keeps the place the compositor has for it unless it is new where the compositor
//! brings no place back, its place is not valid, or its client's arrangement changed. A console
//! pin comes first, then the place of the display a mode switch replaces, then that live place,
//! then the client's arrangement ([`crate::client_screens`]), then the end of the row. Valid:
//! it overlaps nothing by more than a unit, and the desktop stays one piece through it (it
//! touches, within a unit, a lit output or a display that stays put). A further screen moves
//! when its screen 0 does.
//!
//! A device's kept screen that its session does not use yields: the session's screens are
//! placed as if it were gone, and it moves past the row if one lands on it. A lone member alone
//! on the desktop sits at the origin. A larger group alone on the desktop reaches neither left
//! of nor above the origin, unless the display at the origin is the desktop's primary. Then the
//! group is not shifted, and the origin stays taken: by a member pinned there or taking the
//! place of a display that sat there, else by the display live there, a console pin elsewhere
//! notwithstanding. Nothing moves while the read misses a held display, or shows two members
//! for one client screen (a mode switch in flight).

use crate::client_screens::{place_screens, ScreenAsk, Spot};
use crate::layout::{Placement, Rect};

// A client's screens on the desktop as its monitors sit, and the placing rule the plan asks.
#[path = "client_screens.rs"]
pub mod client_screens;

// The pass every system's holder of displays feeds: read the desktop, plan, move.
#[path = "registry/pass.rs"]
pub(crate) mod pass;

/// One member of the group.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Member<'a> {
    /// Where the compositor has it now, at its live desktop size. `None` when the read does
    /// not name it exactly once: the pass leaves it alone.
    pub live: Option<Rect>,
    /// The console's pin for its slot.
    pub pin: Option<Placement>,
    /// Made by the acquire this pass runs for.
    pub new: bool,
    /// Kept with no session while its device has a display of the group in a session.
    pub unused: bool,
    /// The client screen it shows: its device (fingerprint hex), and its index in that
    /// client's list.
    pub screen: Option<(&'a str, u8)>,
    /// Where the display it replaces sits: a mode switch makes a display anew, in its place.
    pub was: Option<Placement>,
}

/// One device's client arrangement.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Client<'a> {
    pub device: &'a str,
    /// Its screens, screen 0 first.
    pub asks: &'a [ScreenAsk],
    /// Not the arrangement the host last arranged this set of outputs from.
    pub changed: bool,
    /// The host arranged this device on exactly this set of outputs before, so a restoring
    /// compositor brought its new outputs back to where they were.
    pub restored: bool,
}

/// What a pass knows of the desktop.
pub(crate) struct Desktop<'a> {
    pub members: &'a [Member<'a>],
    pub clients: &'a [Client<'a>],
    /// Every other lit output.
    pub lit: &'a [Rect],
    /// The compositor brings a new output back where it last had it for this set of outputs
    /// ([`Client::restored`] says whether it had one).
    pub restores: bool,
    /// The display at the origin is the desktop's primary: whatever sits at the origin stays
    /// there, and a group alone on the desktop is not shifted.
    pub origin_is_primary: bool,
    /// The size a screen still to build takes on this desktop.
    pub unbuilt: &'a dyn Fn(&ScreenAsk) -> (i32, i32),
}

/// `r`'s span on each axis, in `i64`: a pin is any number a settings file holds.
fn spans(r: Rect) -> [(i64, i64); 2] {
    let (x, y) = (i64::from(r.x), i64::from(r.y));
    [(x, x + i64::from(r.w)), (y, y + i64::from(r.h))]
}

/// Do two rects share more than a unit on both axes?
fn clash(a: Rect, b: Rect) -> bool {
    let shared = |(a0, a1): (i64, i64), (b0, b1): (i64, i64)| a1.min(b1) - a0.max(b0) > 1;
    let ([ax, ay], [bx, by]) = (spans(a), spans(b));
    shared(ax, bx) && shared(ay, by)
}

/// Are two rects within a unit of each other?
fn near(a: Rect, b: Rect) -> bool {
    let gap = |(a0, a1): (i64, i64), (b0, b1): (i64, i64)| (b0 - a1).max(a0 - b1) <= 1;
    let ([ax, ay], [bx, by]) = (spans(a), spans(b));
    gap(ax, bx) && gap(ay, by)
}

/// Right of every rect in `taken`, at the top: the end of the row; the origin with none.
fn row_end(r: Rect, taken: impl Iterator<Item = Rect>) -> Rect {
    let x = taken.map(|t| t.x.saturating_add(t.w)).max().unwrap_or(0);
    Rect { x, y: 0, ..r }
}

/// [`sighted_plan`], a blind plan moving nothing.
#[cfg(test)]
fn plan(desktop: &Desktop) -> Vec<Option<Placement>> {
    sighted_plan(desktop).unwrap_or_else(|| vec![None; desktop.members.len()])
}

/// Where each member goes, `None` leaving it where it is. `None` for the whole when a held
/// display went unread and nothing could be planned.
fn sighted_plan(desktop: &Desktop) -> Option<Vec<Option<Placement>>> {
    let shown = |m: &Member| !m.unused && m.screen.is_some();
    let doubled = |m: &Member| {
        shown(m)
            && (desktop.members.iter())
                .filter(|o| shown(o) && o.screen == m.screen)
                .count()
                > 1
    };
    let mut ms: Vec<Member> = (desktop.members.iter())
        .map(|m| Member {
            live: m.live.filter(|_| !doubled(m)),
            ..*m
        })
        .collect();
    // Where the display at the origin is the primary, the origin stays taken: by a lit output, by
    // a member pinned there or taking a place there, else by the member live there, held as if
    // pinned. Windows refuses a desktop with nothing at the origin.
    let at_zero = |r: &Rect| (r.x, r.y) == (0, 0);
    let fixed_at_zero = |m: &Member| !m.unused && m.pin.or(m.was) == Some(Placement { x: 0, y: 0 });
    let held = desktop.origin_is_primary
        && !desktop.lit.iter().any(at_zero)
        && !ms.iter().any(fixed_at_zero);
    let holder = (ms.iter_mut().filter(|_| held)).find(|m| m.live.as_ref().is_some_and(at_zero));
    if let Some(m) = holder {
        *m = Member {
            pin: Some(Placement { x: 0, y: 0 }),
            unused: false,
            screen: m.screen.filter(|_| !m.unused),
            ..*m
        };
    }
    let ms = ms.as_slice();
    let n = ms.len();
    // A held display the read missed sits somewhere unknown, so any move could land on it.
    if ms.iter().any(|m| !m.unused && m.live.is_none()) {
        return None;
    }
    let client = |d: &str| desktop.clients.iter().find(|c| c.device == d);
    let mut at: Vec<Option<Rect>> = vec![None; n];
    for (i, m) in ms.iter().enumerate() {
        if let (Some(p), Some(r)) = (m.pin.or(m.was), m.live) {
            at[i] = Some(Rect {
                x: p.x,
                y: p.y,
                ..r
            });
        }
    }
    let fixed: Vec<bool> = (0..n).map(|i| at[i].is_some() && !ms[i].unused).collect();
    // Screen 0 is what its client's arrangement hangs from: a change there moves the rest.
    let changed = |m: &Member| {
        (m.screen.filter(|(_, k)| *k != 0))
            .and_then(|(d, _)| client(d))
            .is_some_and(|c| c.changed)
    };
    let restored = |m: &Member| {
        desktop.restores && (m.screen.and_then(|(d, _)| client(d))).is_none_or(|c| c.restored)
    };
    let mut moves: Vec<bool> = (0..n)
        .map(|i| {
            let m = &ms[i];
            at[i].is_none() && !m.unused && ((m.new && !restored(m)) || changed(m))
        })
        .collect();
    // The rest keep their places where they overlap nothing. Of two stacked displays the newer
    // one moves, and of a further screen and its screen 0 the further screen moves.
    let mut keep: Vec<usize> = (0..n)
        .filter(|&i| at[i].is_none() && !ms[i].unused && !moves[i])
        .collect();
    keep.sort_by_key(|&i| (ms[i].new, ms[i].screen.map_or(0, |(_, k)| k)));
    for &i in &keep {
        let r = ms[i].live.unwrap_or_default();
        let taken = (0..n).filter_map(|j| at[j].filter(|_| !ms[j].unused));
        if taken
            .chain(desktop.lit.iter().copied())
            .any(|o| clash(r, o))
        {
            moves[i] = true;
        } else {
            at[i] = Some(r);
        }
    }
    settle(ms, &keep, &fixed, &mut at, &mut moves, desktop.lit);
    let decided = |at: &[Option<Rect>]| -> Vec<Rect> {
        (0..n)
            .filter(|&i| !ms[i].unused)
            .filter_map(|i| at[i])
            .chain(desktop.lit.iter().copied())
            .collect()
    };
    let member_of = |c: &Client, index: u8| {
        (0..n).find(|&i| ms[i].screen == Some((c.device, index)) && !ms[i].unused)
    };
    // A client's screen 0 that moves goes to the end of the row; the rest follow it.
    let mut whole: Vec<Rect> = Vec::new();
    let mut building: Vec<&str> = Vec::new();
    for c in desktop.clients {
        let Some(s0) = member_of(c, 0) else {
            continue;
        };
        if moves[s0] {
            let r = ms[s0].live.unwrap_or_default();
            at[s0] = Some(row_end(r, decided(&at).into_iter()));
        }
        let Some(first) = at[s0] else {
            continue;
        };
        let spot = |k: usize, unbuilt: Spot| match member_of(c, c.asks[k].index) {
            Some(i) if at[i].is_some() => Spot::At(at[i].unwrap_or_default()),
            Some(i) if moves[i] => ms[i].live.map_or(unbuilt, |r| Spot::Size(r.w, r.h)),
            _ => unbuilt,
        };
        let mut spots: Vec<Spot> = (0..c.asks.len()).map(|k| spot(k, Spot::Unbuilt)).collect();
        spots[0] = Spot::At(first);
        let others: Vec<Rect> = (0..n)
            .filter(|&i| !ms[i].unused && ms[i].screen.is_none_or(|(d, _)| d != c.device))
            .filter_map(|i| at[i])
            .chain(desktop.lit.iter().copied())
            .collect();
        let placed = place_screens(c.asks, &spots, &others);
        for (k, a) in c.asks.iter().enumerate() {
            let (Some(i), Some(p)) = (member_of(c, a.index), placed.get(k).copied().flatten())
            else {
                continue;
            };
            if moves[i] && at[i].is_none() {
                at[i] = ms[i].live.map(|r| Rect {
                    x: p.x,
                    y: p.y,
                    ..r
                });
            }
        }
        // The screens still to build, each at the size it will take, so the origin rule below
        // leaves room for one left of or above screen 0 before it is built.
        if desktop.lit.is_empty() {
            let mut est: Vec<Spot> = (c.asks.iter())
                .map(|a| match member_of(c, a.index).and_then(|i| at[i]) {
                    Some(r) => Spot::At(r),
                    None => {
                        let (w, h) = (desktop.unbuilt)(a);
                        Spot::Size(w, h)
                    }
                })
                .collect();
            est[0] = Spot::At(first);
            let rects = place_screens(c.asks, &est, &others);
            let before = whole.len();
            whole.extend(rects.iter().zip(&est).filter_map(|(p, s)| match (p, s) {
                (Some(p), Spot::Size(w, h)) => Some(Rect {
                    x: p.x,
                    y: p.y,
                    w: *w,
                    h: *h,
                }),
                _ => None,
            }));
            if whole.len() > before {
                building.push(c.device);
            }
        }
    }
    // Everything else that moves goes to the end of the row.
    for i in 0..n {
        if moves[i] && at[i].is_none() {
            let r = ms[i].live.unwrap_or_default();
            at[i] = Some(row_end(r, decided(&at).into_iter()));
        }
    }
    if desktop.lit.is_empty() {
        origin(ms, &mut at, &whole, &building, desktop.origin_is_primary);
    }
    // A kept screen its device's session does not use moves past the row if one lands on it.
    for i in 0..n {
        let Some(r) = at[i].or(ms[i].live).filter(|_| ms[i].unused) else {
            continue;
        };
        if decided(&at).iter().any(|t| clash(r, *t)) {
            let unused = (0..n)
                .filter(|&j| j != i && ms[j].unused)
                .filter_map(|j| at[j].or(ms[j].live));
            at[i] = Some(row_end(r, decided(&at).into_iter().chain(unused)));
        }
    }
    let placed = (0..n)
        .map(|i| {
            let r = at[i]?;
            let moved = ms[i].live.is_none_or(|l| (l.x, l.y) != (r.x, r.y));
            moved.then_some(Placement { x: r.x, y: r.y })
        })
        .collect();
    Some(placed)
}

/// Drop from `at` each kept member (in `keep`, not `fixed`) the desktop does not stay one piece
/// through, and each further screen whose screen 0 moves. A kept member stays once it touches a
/// lit output, a fixed member, a kept member that stays, or an unused member that touches one of
/// those. With no lit output and no fixed member, the first in `keep` stays.
fn settle(
    ms: &[Member],
    keep: &[usize],
    fixed: &[bool],
    at: &mut [Option<Rect>],
    moves: &mut [bool],
    lit: &[Rect],
) {
    let n = ms.len();
    let screen_0 = |d: &str| (0..n).find(|&j| !ms[j].unused && ms[j].screen == Some((d, 0)));
    // An unused member is still on the desktop: it joins the members it touches, but starts no
    // piece of its own.
    let unused: Vec<usize> = (0..n).filter(|&j| ms[j].unused).collect();
    loop {
        let kept: Vec<usize> = keep.iter().copied().filter(|&i| at[i].is_some()).collect();
        let mut stays: Vec<Rect> = (0..n)
            .filter(|&j| fixed[j])
            .filter_map(|j| at[j])
            .chain(lit.iter().copied())
            .collect();
        let mut reached = vec![false; n];
        if let (true, Some(&i)) = (stays.is_empty(), kept.first()) {
            reached[i] = true;
            stays.extend(at[i]);
        }
        let mut grew = true;
        while grew {
            grew = false;
            for &i in kept.iter().chain(&unused) {
                let Some(r) = at[i].or(ms[i].live) else {
                    continue;
                };
                if !reached[i] && stays.iter().any(|o| near(r, *o)) {
                    reached[i] = true;
                    stays.push(r);
                    grew = true;
                }
            }
        }
        let follows = |i: usize| {
            (ms[i].screen.filter(|(_, k)| *k != 0))
                .and_then(|(d, _)| screen_0(d))
                .is_some_and(|s0| moves[s0])
        };
        let drop: Vec<usize> = (kept.iter().copied())
            .filter(|&i| !reached[i] || follows(i))
            .collect();
        if drop.is_empty() {
            return;
        }
        for i in drop {
            at[i] = None;
            moves[i] = true;
        }
    }
}

/// A group alone on the desktop: a lone member at the origin; else every member but the kept
/// unused shifted so none (`whole`, the screens still to build, included) reaches left of or
/// above the origin. A pin holds the desktop where it is. So does a display that stays put
/// while its device places nothing: `building` names the devices with screens still to build.
/// Where the display at the origin is the primary (`origin_is_primary`), nothing is shifted.
fn origin(
    ms: &[Member],
    at: &mut [Option<Rect>],
    whole: &[Rect],
    building: &[&str],
    origin_is_primary: bool,
) {
    let held: Vec<usize> = (0..ms.len()).filter(|&i| !ms[i].unused).collect();
    if held.iter().any(|&i| ms[i].pin.is_some()) {
        return;
    }
    if let ([i], true) = (held.as_slice(), whole.is_empty()) {
        at[*i] = at[*i].map(|r| Rect { x: 0, y: 0, ..r });
        return;
    }
    if origin_is_primary {
        return;
    }
    let rects = (held.iter().filter_map(|&i| at[i])).chain(whole.iter().copied());
    let (min_x, min_y) = rects.fold((0, 0), |(x, y), r| (x.min(r.x), y.min(r.y)));
    if (min_x, min_y) == (0, 0) {
        return;
    }
    let device = |i: usize| ms[i].screen.map(|(d, _)| d);
    let stays = |i: usize| (ms[i].live.zip(at[i])).is_some_and(|(l, a)| (l.x, l.y) == (a.x, a.y));
    let placing = |d: Option<&str>| {
        d.is_some_and(|d| building.contains(&d))
            || held.iter().any(|&j| device(j) == d && !stays(j))
    };
    if held.iter().any(|&i| !placing(device(i))) {
        return;
    }
    for &i in &held {
        at[i] = at[i].map(|r| Rect {
            x: r.x.saturating_sub(min_x),
            y: r.y.saturating_sub(min_y),
            ..r
        });
    }
}

/// `moves` (member, target) in an order where no step lands on a member that has not moved
/// yet, as far as one exists; `live` is where each member is now. niri pushes an output
/// that would overlap another. When every move left lands on one, the first member not yet
/// parked steps past every display and target, then takes its move later.
pub(crate) fn move_order(live: &[Option<Rect>], moves: &[(usize, Rect)]) -> Vec<(usize, Rect)> {
    let mut now = live.to_vec();
    let mut left = moves.to_vec();
    let mut parked: Vec<usize> = Vec::new();
    let mut out = Vec::with_capacity(left.len());
    while !left.is_empty() {
        let lands = |&(i, to): &(usize, Rect)| {
            (now.iter().enumerate()).any(|(j, r)| j != i && r.is_some_and(|r| clash(to, r)))
        };
        let step = match left.iter().position(|m| !lands(m)) {
            Some(k) => left.remove(k),
            None => match left.iter().find(|m| !parked.contains(&m.0)).copied() {
                Some((i, to)) => {
                    let end = (now.iter().flatten().chain(left.iter().map(|m| &m.1)))
                        .map(|r| r.x.saturating_add(r.w))
                        .max()
                        .unwrap_or(0);
                    parked.push(i);
                    (i, Rect { x: end, y: 0, ..to })
                }
                None => left.remove(0),
            },
        };
        if let Some(r) = now.get_mut(step.0) {
            *r = Some(step.1);
        }
        out.push(step);
    }
    out
}

/// The record of a device's arrangement: its screens relative to screen 0, in list order.
pub(crate) fn arrangement_key(asks: &[ScreenAsk]) -> String {
    let Some(first) = asks.first() else {
        return String::new();
    };
    asks.iter()
        .map(|a| {
            let (x, y) = (
                i64::from(a.x) - i64::from(first.x),
                i64::from(a.y) - i64::from(first.y),
            );
            format!("{}:{x},{y},{}x{}", a.index, a.w, a.h)
        })
        .collect::<Vec<_>>()
        .join(";")
}

#[cfg(test)]
#[path = "arrangement_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "placing_tests.rs"]
mod placing_tests;
