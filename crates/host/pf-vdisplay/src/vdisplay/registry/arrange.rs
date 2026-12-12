//! One arrangement pass over a Linux desktop's group of displays: read where the compositor has
//! each output, ask [`arrangement::sighted_plan`], move what it answers, and keep the places for
//! `/display/state`. A pass runs after each display joins its group, after a client moves a
//! screen, and once more [`RECHECK_AFTER`] later, for a compositor that rearranged since. A
//! display that leaves queues one pass [`RECHECK_AFTER`] later. After a compositor reloads its
//! config, a pass puts the group back as the last pass left it ([`reloaded`]).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::super::pool::{in_group, Entry};
use crate::arrangement::{self, Client, Desktop, Member};
use crate::client_screens::ScreenAsk;
use crate::layout::{Placement, Rect};
use crate::{lifecycle, policy, Placing, VirtualDisplay};

/// One pass at a time: two would each read the desktop before the other's moves.
static ARRANGE: Mutex<()> = Mutex::new(());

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

/// A group member as the pool has it.
struct Seen {
    generation: u64,
    name: Option<String>,
    pin: Option<Placement>,
    active: bool,
    /// The device (fingerprint hex) and the client's index of the screen it shows.
    screen: Option<(String, u8)>,
    /// Where the last pass left it, and the scale it read.
    place: Option<(i32, i32)>,
    scale: f64,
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

/// One pass. Answers `made` when the read could not show it (KWin names a mode switch's new
/// output as it names the old one), with the place it takes, for the recheck. An afresh pass
/// takes every display as new, every client's arrangement as changed, and no place as brought
/// back by the compositor.
fn pass(
    vd: &mut dyn VirtualDisplay,
    group: &str,
    made: Option<Made>,
    leaving: Option<u64>,
    how: How,
) -> Option<Made> {
    let _one = ARRANGE.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = how == How::Afresh;
    // Taken under ARRANGE: no pass between the reload and its restore keeps the reload's places.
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
    let (seen, left, left_place, undo) = {
        let es = super::reg().entries.lock().unwrap();
        let seen: Vec<Seen> = (es.iter().filter(|e| in_group(e, group, leaving)))
            .map(|e| {
                let member = crate::layout::Member {
                    identity_slot: e.identity_slot,
                    width: 0,
                };
                Seen {
                    generation: e.generation,
                    name: name_of(e),
                    pin: crate::layout::pin(&member, &layout_policy),
                    active: matches!(e.life, lifecycle::State::Active { .. }),
                    screen: crate::identity::screen_of(policy::fp_hex(e.client)),
                    place: e.place,
                    scale: e.scale,
                }
            })
            .collect();
        let leaver = es.iter().find(|e| Some(e.generation) == leaving);
        let left: Vec<String> = leaver.and_then(name_of).into_iter().collect();
        let undo: Vec<u64> = (es.iter().filter(|e| in_group(e, group, leaving)))
            .flat_map(|e| e.undo_seqs.iter().copied())
            .collect();
        (seen, left, leaver.and_then(|e| e.place), undo)
    };
    if seen.is_empty() {
        return None;
    }
    if restore {
        crate::topology_journal::redo(&undo, vd);
    }
    let mut heads = match vd.heads() {
        Ok(heads) => heads,
        Err(e) => {
            tracing::debug!(group, error = %format!("{e:#}"), "display group not arranged: no head list");
            return made;
        }
    };
    // A reload puts a scale the compositor had at 1 back to 1; put back the one recorded.
    let reset: Vec<(String, f64)> = (seen.iter())
        .filter(|_| restore)
        .filter_map(|s| {
            let name = s.name.clone()?;
            let shown = heads.iter().find(|h| h.connector == name)?.scale;
            let one = |v: f64| (v - 1.0).abs() < 1e-6;
            (one(shown) && !one(s.scale)).then_some((name, s.scale))
        })
        .collect();
    if !reset.is_empty() {
        match vd.scale_heads(&reset) {
            Ok(()) => heads = vd.heads().unwrap_or(heads),
            Err(e) => {
                tracing::warn!(group, error = %format!("{e:#}"), "scales not put back after a config reload")
            }
        }
    }
    // A name the read shows twice (a mode switch in flight, a shared identity) is left alone.
    let read = |name: &str| {
        let mut named = heads.iter().filter(|h| h.connector == name);
        match (named.next(), named.next()) {
            (Some(h), None) if h.enabled => Some(h),
            _ => None,
        }
    };
    let rect_of = |h: &crate::monitors::PhysicalMonitor| {
        let (w, height) = h.desktop_size();
        Rect {
            x: h.x,
            y: h.y,
            w,
            h: height,
        }
    };
    let live: Vec<Option<(Rect, f64)>> = (seen.iter())
        .map(|s| {
            let h = read(s.name.as_deref()?)?;
            Some((rect_of(h), h.scale))
        })
        .collect();
    let noted: Vec<(String, std::sync::Arc<[ScreenAsk]>)> = {
        let mut devices: Vec<&String> = seen
            .iter()
            .filter_map(|s| s.screen.as_ref().map(|(d, _)| d))
            .collect();
        devices.sort();
        devices.dedup();
        (devices.into_iter())
            .filter_map(|d| Some((d.clone(), crate::client_screens::noted(d)?)))
            .collect()
    };
    let names: Vec<&str> = seen.iter().filter_map(|s| s.name.as_deref()).collect();
    // Every output the compositor lists, the host's own monitors included: KWin brings an
    // arrangement back only for the very set it stored it for.
    let mut outputs: Vec<&str> = heads.iter().map(|h| h.connector.as_str()).collect();
    outputs.sort();
    let set = outputs.join(",");
    let keys: Vec<String> = noted
        .iter()
        .map(|(_, asks)| arrangement::arrangement_key(asks))
        .collect();
    let clients: Vec<Client> = {
        let record = crate::identity::arranged()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (noted.iter().zip(&keys))
            .map(|((device, asks), key)| Client {
                device,
                asks,
                changed: fresh || record.get(&set, device) != Some(key.as_str()),
                restored: !fresh && record.exact(&set, device),
            })
            .collect()
    };
    let device_active = |d: &str| {
        (seen.iter()).any(|s| s.active && s.screen.as_ref().is_some_and(|(sd, _)| sd == d))
    };
    let is_made = |s: &Seen| made.is_some_and(|m| m.generation == s.generation);
    let restores = vd.placing() == Placing::RegistryRestored && !fresh;
    // The display a mode switch replaces: read apart from the one replacing it, else where the
    // last pass left it. KWin brings the replaced place back itself, a by-hand one included.
    let was = (made.and_then(|m| m.was))
        .or_else(|| (left.first().and_then(|n| read(n))).map(|h| Placement { x: h.x, y: h.y }))
        .or(left_place
            .filter(|_| !restores)
            .map(|(x, y)| Placement { x, y }));
    let members: Vec<Member> = (seen.iter().zip(&live))
        .map(|(s, l)| {
            let screen = (s.screen.as_ref())
                .filter(|(d, _)| noted.iter().any(|(n, _)| n == d))
                .map(|(d, k)| (d.as_str(), *k));
            Member {
                live: l.map(|(r, _)| r),
                pin: s.pin,
                new: fresh || is_made(s),
                unused: !s.active && screen.is_some_and(|(d, _)| device_active(d)),
                screen,
                was: was.filter(|_| is_made(s)).or_else(|| {
                    let recorded = s.place.filter(|_| restore);
                    recorded.map(|(x, y)| Placement { x, y })
                }),
            }
        })
        .collect();
    // An output that looks like ours outside the group, while a create is in flight, is that
    // create's: its own pass places it. Otherwise it is a screen on the desktop, like the
    // `HEADLESS-1` a headless sway starts with.
    let making = MAKING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&vd.name());
    let on_desk = |h: &&crate::monitors::PhysicalMonitor| {
        let theirs = h.managed && making && !names.contains(&h.connector.as_str());
        h.enabled && !theirs && !left.contains(&h.connector)
    };
    let lit: Vec<Rect> = (heads.iter().filter(on_desk))
        .filter(|h| !names.contains(&h.connector.as_str()))
        .map(rect_of)
        .collect();
    // A screen still to build, at the scale its row starts it at.
    let unbuilt = |a: &ScreenAsk| {
        let scale = crate::Screen::predict(vd.kind(), (a.w, a.h), a.panel_mm);
        let side = |px: u32| crate::layout::desktop_extent(i64::from(px), scale);
        (side(a.w), side(a.h))
    };
    let desktop = Desktop {
        members: &members,
        clients: &clients,
        lit: &lit,
        restores,
        unbuilt: &unbuilt,
    };
    let sighted = arrangement::sighted_plan(&desktop);
    let targets = sighted.clone().unwrap_or_else(|| vec![None; members.len()]);
    let moves: Vec<(usize, Rect)> = (targets.iter().enumerate())
        .filter_map(|(i, t)| {
            let (r, _) = live[i]?;
            t.map(|p| {
                (
                    i,
                    Rect {
                        x: p.x,
                        y: p.y,
                        ..r
                    },
                )
            })
        })
        .collect();
    let now: Vec<Option<Rect>> = members.iter().map(|m| m.live).collect();
    let mut ordered: Vec<(String, i32, i32)> = (arrangement::move_order(&now, &moves).into_iter())
        .filter_map(|(i, r)| Some((seen[i].name.clone()?, r.x, r.y)))
        .collect();
    // Hyprland, sway and niri put an output with no place of its own right of every placed
    // one. Before a move, each other output on the desktop is placed where it is, leftmost
    // first, so that none of them moves.
    if !ordered.is_empty() && vd.placing() == Placing::Registry {
        let moved =
            |h: &&crate::monitors::PhysicalMonitor| ordered.iter().any(|(n, ..)| *n == h.connector);
        let mut hold: Vec<(String, i32, i32)> = (heads.iter().filter(on_desk))
            .filter(|h| !moved(h))
            .map(|h| (h.connector.clone(), h.x, h.y))
            .collect();
        hold.sort_by_key(|&(_, x, y)| (x, y));
        ordered.splice(0..0, hold);
    }
    let placed = ordered.is_empty()
        || {
            let done = vd.place_heads(&ordered);
            if let Err(e) = &done {
                tracing::warn!(group, ?ordered, error = %format!("{e:#}"), "display group not arranged");
            } else {
                tracing::info!(group, ?ordered, "display group arranged");
            }
            done.is_ok()
        };
    if placed && sighted.is_some() {
        // A device is arranged once each screen its client asked for shows on one display the
        // read found, and no display of it in use went unread.
        let read_all = |c: &Client| {
            let used = |m: &&Member| !m.unused && m.screen.is_some_and(|(d, _)| d == c.device);
            let shows = |index: u8| {
                (members.iter().filter(used))
                    .filter(|m| m.live.is_some() && m.screen.is_some_and(|(_, k)| k == index))
                    .count()
                    == 1
            };
            members.iter().filter(used).all(|m| m.live.is_some())
                && c.asks.iter().all(|a| shows(a.index))
        };
        let mut record = crate::identity::arranged()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (c, key) in clients.iter().zip(&keys) {
            if read_all(c) {
                record.set(&set, c.device, key);
            }
        }
    }
    // Where each read display is now: where the pass moved it, else where it was.
    let at: Vec<Option<(i32, i32)>> = (0..seen.len())
        .map(|i| {
            let (r, _) = live[i]?;
            let to = targets[i].filter(|_| placed);
            Some(to.map_or((r.x, r.y), |p| (p.x, p.y)))
        })
        .collect();
    let finals: Vec<(String, i32, i32)> = (seen.iter().zip(&at))
        .filter_map(|(s, a)| {
            let (x, y) = (*a)?;
            Some((s.name.clone()?, x, y))
        })
        .collect();
    vd.note_places(&finals);
    // `/display/state` shows where each display is, at the scale it shows now.
    {
        let mut es = super::reg().entries.lock().unwrap();
        for (i, s) in seen.iter().enumerate() {
            let (Some(to), Some((_, scale))) = (at[i], live[i]) else {
                continue;
            };
            let Some(e) = es.iter_mut().find(|e| e.generation == s.generation) else {
                continue;
            };
            e.place = Some(to);
            e.scale = scale;
        }
    }
    let unread = (seen.iter().zip(&live)).any(|(s, l)| is_made(s) && l.is_none());
    made.filter(|_| unread).map(|m| Made { was, ..m })
}
