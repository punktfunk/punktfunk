//! The Linux pool's side of the arrangement pass ([`crate::registry::pass`]): which displays
//! form a group, when a pass runs, and what a compositor's reload asks of it. A pass runs after
//! each display joins its group, after a client moves a screen, and once more [`RECHECK_AFTER`]
//! later, for a compositor that rearranged since. A display that leaves queues one pass
//! [`RECHECK_AFTER`] later. After a compositor reloads its config, a pass puts the group back as
//! the last pass left it ([`reloaded`]).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::super::pass::{self, Arranging, Desk, Group, Seen};
use super::super::pool::{in_group, Entry};
use crate::client_screens::ScreenAsk;
use crate::layout::Placement;
use crate::{lifecycle, policy, Placing, VirtualDisplay};

/// A display an acquire made, and where the display it replaces sat.
#[derive(Clone, Copy)]
struct Made {
    generation: u64,
    was: Option<Placement>,
}

/// A pass the reaper runs once due.
struct Recheck {
    at: Instant,
    backend: &'static str,
    group: String,
    /// A display an acquire made that its own pass could not read.
    made: Option<Made>,
}

/// The passes [`arrange`] asked for, one per backend and group.
static RECHECK: Mutex<Vec<Recheck>> = Mutex::new(Vec::new());

/// Backends whose compositor reloaded its config since the reaper last restored them.
static RELOADED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// What a pass keeps of the desktop it reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    /// Every valid place.
    Keep,
    /// Nothing: each display as if it had just connected, no place arranged by hand.
    Afresh,
    /// The places, scales and switched-off monitors the last passes left: a config reload
    /// dropped what the host set at runtime.
    Restore,
}

/// The compositor of `backend` reloaded its config and dropped what the host set at runtime.
/// Until the reaper's next tick restores the desktop group, every pass over it restores too,
/// so none takes the reload's places for places made by hand.
pub(in crate::registry) fn reloaded(backend: &'static str) {
    let mut r = RELOADED.lock().unwrap_or_else(|e| e.into_inner());
    if !r.contains(&backend) {
        r.push(backend);
    }
}

/// KWin brings back an arrangement it stored for a set of outputs when that set appears, and
/// relights a monitor its stored setup switched off 2 s after a create.
const RECHECK_AFTER: Duration = Duration::from_secs(3);

/// The backends with a create in flight, once per create.
static MAKING: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// A create in flight on a backend, from before `create` until its display is in the pool.
/// Its output may already be listed with no entry behind it.
pub(in crate::registry) struct Making(&'static str);

impl Making {
    pub(in crate::registry) fn new(backend: &'static str) -> Self {
        MAKING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(backend);
        Making(backend)
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        let mut m = MAKING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = m.iter().position(|b| *b == self.0) {
            m.swap_remove(i);
        }
    }
}

/// Queue one pass over `group` [`RECHECK_AFTER`] from now: a display of it left, and the
/// compositor may have moved the rest (KWin brings back what it stored for the set left).
pub(in crate::registry) fn after_leave(backend: &'static str, group: String) {
    let mut due = RECHECK.lock().unwrap_or_else(|e| e.into_inner());
    if due.iter().any(|r| r.backend == backend && r.group == group) {
        return;
    }
    due.push(Recheck {
        at: Instant::now() + RECHECK_AFTER,
        backend,
        group,
        made: None,
    });
}

/// Arrange `group`, then once more a little later. `made` is the display this acquire just
/// created; `leaving` is the one a mode switch is replacing, which the pass leaves out.
pub(in crate::registry) fn arrange(
    vd: &mut dyn VirtualDisplay,
    group: &str,
    made: Option<u64>,
    leaving: Option<u64>,
) {
    run(vd, group, made, leaving, How::Keep);
}

/// Arrange `group` as if each display had just connected and nothing had been arranged by
/// hand: the operator asked the host to arrange automatically.
pub(in crate::registry) fn arrange_afresh(vd: &mut dyn VirtualDisplay, group: &str) {
    run(vd, group, None, None, How::Afresh);
}

fn run(
    vd: &mut dyn VirtualDisplay,
    group: &str,
    made: Option<u64>,
    leaving: Option<u64>,
    how: How,
) {
    if vd.placing() == Placing::Compositor {
        say_unplaced(vd, group);
        return;
    }
    let made = made.map(|generation| Made {
        generation,
        was: None,
    });
    let unread = pass(vd, group, made, leaving, how);
    let backend = vd.name();
    let mut due = RECHECK.lock().unwrap_or_else(|e| e.into_inner());
    let earlier = (due.iter()).position(|r| r.backend == backend && r.group == group);
    let carried = earlier.and_then(|k| due.swap_remove(k).made);
    due.push(Recheck {
        at: Instant::now() + RECHECK_AFTER,
        backend,
        group: group.to_string(),
        made: unread.or(carried),
    });
}

/// A compositor whose row does not place lays out its outputs itself. The log says so once per
/// backend when `group` holds a console layout pin or two screens of one client, which a
/// placing compositor would have honoured.
fn say_unplaced(vd: &dyn VirtualDisplay, group: &str) {
    let layout = policy::prefs()
        .configured_effective()
        .map(|e| e.layout)
        .unwrap_or_default();
    let asked = {
        let es = super::reg().entries.lock().unwrap();
        let members: Vec<&Entry> = es.iter().filter(|e| in_group(e, group, None)).collect();
        let pinned = members.iter().any(|e| {
            let member = crate::layout::Member {
                identity_slot: e.identity_slot,
                width: 0,
            };
            crate::layout::pin(&member, &layout).is_some()
        });
        let arranged = members.len() > 1
            && members.iter().any(|e| {
                let device = crate::identity::screen_of(policy::fp_hex(e.client));
                let asks = device.and_then(|(d, _)| crate::client_screens::noted(&d));
                asks.is_some_and(|asks| asks.len() > 1)
            });
        match (pinned, arranged) {
            (true, _) => "a saved layout",
            (false, true) => "a client's screen arrangement",
            (false, false) => return,
        }
    };
    if crate::backend::first_time("layout", vd.kind()) {
        tracing::info!(
            backend = vd.name(),
            asked,
            cause = "the compositor places its own outputs",
            "display layout not applied"
        );
    }
}

/// The display the pass queued over `group` takes as just made.
#[cfg(test)]
pub(in crate::registry) fn carried(group: &str) -> Option<u64> {
    let due = RECHECK.lock().unwrap_or_else(|e| e.into_inner());
    due.iter()
        .find(|r| r.group == group)?
        .made
        .map(|m| m.generation)
}

/// The reaper's tick: the desktop group of each backend [`reloaded`] put back, then each pass
/// [`arrange`] asked for, once due.
pub(in crate::registry) fn recheck() {
    let reloaded = RELOADED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for backend in reloaded {
        let Some(mut vd) = crate::backend_by_id(backend) else {
            RELOADED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|b| *b != backend);
            continue;
        };
        if vd.placing() != Placing::Compositor {
            // A desktop backend's group is its name.
            pass(&mut *vd, backend, None, None, How::Restore);
            // A player's monitor the reload put on a recorded place is moved off later.
            after_leave(backend, backend.to_string());
        }
    }
    let due: Vec<Recheck> = {
        let mut r = RECHECK.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let (due, wait) = std::mem::take(&mut *r)
            .into_iter()
            .partition(|c| c.at <= now);
        *r = wait;
        due
    };
    for c in due {
        let Some(mut vd) = crate::backend_by_id(c.backend) else {
            continue;
        };
        if vd.placing() != Placing::Compositor {
            pass(&mut *vd, &c.group, c.made, None, How::Keep);
        }
    }
}

/// A Linux backend answers a pass's asks with its own trait methods.
struct Backend<'a> {
    vd: &'a mut dyn VirtualDisplay,
    group: &'a str,
    /// Each member's head and the scale the host recorded for it, when a config reload may have
    /// put that scale back to 1.
    rescale: Vec<(String, f64)>,
}

impl Desk for Backend<'_> {
    /// A reload puts a scale the compositor had at 1 back to 1; the read puts back the one
    /// recorded.
    fn heads(&mut self) -> anyhow::Result<Vec<crate::monitors::PhysicalMonitor>> {
        let heads = self.vd.heads()?;
        let one = |v: f64| (v - 1.0).abs() < 1e-6;
        let reset: Vec<(String, f64)> = (self.rescale.iter())
            .filter(|(name, scale)| {
                let shown = heads.iter().find(|h| h.connector == *name);
                shown.is_some_and(|h| one(h.scale) && !one(*scale))
            })
            .cloned()
            .collect();
        if reset.is_empty() {
            return Ok(heads);
        }
        match self.vd.scale_heads(&reset) {
            Ok(()) => Ok(self.vd.heads().unwrap_or(heads)),
            Err(e) => {
                tracing::warn!(group = self.group, error = %format!("{e:#}"), "scales not put back after a config reload");
                Ok(heads)
            }
        }
    }

    fn place_heads(&mut self, moves: &[(String, i32, i32)]) -> anyhow::Result<()> {
        self.vd.place_heads(moves)
    }

    fn note_places(&mut self, places: &[(String, i32, i32)]) {
        self.vd.note_places(places);
    }

    /// At the scale the backend's row starts a screen at.
    fn unbuilt(&self, a: &ScreenAsk) -> (i32, i32) {
        let scale = crate::Screen::predict(self.vd.kind(), (a.w, a.h), a.panel_mm);
        let side = |px: u32| crate::layout::desktop_extent(i64::from(px), scale);
        (side(a.w), side(a.h))
    }
}

/// One pass over the pool's `group`. Answers `made` when the read could not show it (KWin names
/// a mode switch's new output as it names the old one), with the place it takes, for the
/// recheck.
fn pass(
    vd: &mut dyn VirtualDisplay,
    group: &str,
    made: Option<Made>,
    leaving: Option<u64>,
    how: How,
) -> Option<Made> {
    let one = Arranging::take();
    // Taken in this pass's turn: no pass between the reload and its restore keeps the reload's
    // places.
    let restore = {
        let mut reloaded = RELOADED.lock().unwrap_or_else(|e| e.into_inner());
        let pending = reloaded.contains(&vd.name());
        if pending && how != How::Afresh {
            reloaded.retain(|b| *b != vd.name());
        }
        how == How::Restore || (pending && how == How::Keep)
    };
    let layout_policy = policy::prefs()
        .configured_effective()
        .map(|e| e.layout)
        .unwrap_or_default();
    let name_of = |e: &Entry| e.join_name.as_ref().and_then(|n| n.get().cloned());
    let is_made = |e: &Entry| made.is_some_and(|m| m.generation == e.generation);
    let (seen, pooled, left, left_place, undo) = {
        let es = super::reg().entries.lock().unwrap();
        let members: Vec<&Entry> = es.iter().filter(|e| in_group(e, group, leaving)).collect();
        let seen: Vec<Seen> = (members.iter())
            .map(|e| {
                let member = crate::layout::Member {
                    identity_slot: e.identity_slot,
                    width: 0,
                };
                Seen {
                    name: name_of(e),
                    pin: crate::layout::pin(&member, &layout_policy),
                    active: matches!(e.life, lifecycle::State::Active { .. }),
                    screen: crate::identity::screen_of(policy::fp_hex(e.client)),
                    place: e.place,
                    made: is_made(e),
                }
            })
            .collect();
        let pooled: Vec<(u64, f64)> = members.iter().map(|e| (e.generation, e.scale)).collect();
        let leaver = es.iter().find(|e| Some(e.generation) == leaving);
        let undo: Vec<u64> = (members.iter())
            .flat_map(|e| e.undo_seqs.iter().copied())
            .collect();
        (
            seen,
            pooled,
            leaver.and_then(name_of),
            leaver.and_then(|e| e.place),
            undo,
        )
    };
    if seen.is_empty() {
        return None;
    }
    if restore {
        crate::topology_journal::redo(&undo, vd);
    }
    let rescale: Vec<(String, f64)> = (seen.iter().zip(&pooled))
        .filter(|_| restore)
        .filter_map(|(s, &(_, scale))| Some((s.name.clone()?, scale)))
        .collect();
    let placing = vd.placing();
    let backend = vd.name();
    let making = || {
        MAKING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&backend)
    };
    let mut desk = Backend { vd, group, rescale };
    let asked = Group {
        name: group,
        seen: &seen,
        left,
        left_place,
        was: made.and_then(|m| m.was),
        placing,
        fresh: how == How::Afresh,
        restore,
        making: &making,
    };
    let Some(placed) = pass::pass(&one, &mut desk, &asked) else {
        return made;
    };
    // `/display/state` shows where each display is, at the scale it shows now.
    {
        let mut es = super::reg().entries.lock().unwrap();
        for (&(generation, _), at) in pooled.iter().zip(&placed.at) {
            let Some((to, scale)) = *at else {
                continue;
            };
            let Some(e) = es.iter_mut().find(|e| e.generation == generation) else {
                continue;
            };
            e.place = Some(to);
            e.scale = scale;
        }
    }
    made.filter(|_| placed.unread).map(|m| Made {
        was: placed.was,
        ..m
    })
}
