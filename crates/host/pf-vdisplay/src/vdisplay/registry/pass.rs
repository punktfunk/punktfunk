//! The arrangement pass over one group of displays, on any system: read where every head is, ask
//! [`arrangement::sighted_plan`], move what it answers, and keep the arrangement record. Whoever
//! holds the displays hands the pass its members ([`Seen`]) and answers what it asks of the
//! desktop ([`Desk`]); the pass hands back where each member is, for that holder to keep.
//!
//! One pass runs at a time ([`Arranging`]): two would each read the desktop before the other's
//! moves.

use std::sync::{Mutex, MutexGuard};

use crate::arrangement::{self, Client, Desktop, Member};
use crate::client_screens::ScreenAsk;
use crate::layout::{Placement, Rect};
use crate::monitors::PhysicalMonitor;
use crate::Placing;

static ARRANGE: Mutex<()> = Mutex::new(());

/// The one pass that may run now. Held from before a holder reads its members until it has
/// kept what the pass answered.
pub(crate) struct Arranging {
    _held: MutexGuard<'static, ()>,
}

impl Arranging {
    pub(crate) fn take() -> Self {
        Arranging {
            _held: ARRANGE.lock().unwrap_or_else(|e| e.into_inner()),
        }
    }
}

/// What a pass asks of the desktop the group lives on.
pub(crate) trait Desk {
    /// Every head the desktop lists, disabled ones and the player's monitors included.
    fn heads(&mut self) -> anyhow::Result<Vec<PhysicalMonitor>>;
    /// Move each named head to its place, in this order.
    fn place_heads(&mut self, moves: &[(String, i32, i32)]) -> anyhow::Result<()>;
    /// Where each named head sits once the pass is done, moved or not.
    fn note_places(&mut self, places: &[(String, i32, i32)]);
    /// The size a screen still to build takes on this desktop.
    fn unbuilt(&self, ask: &ScreenAsk) -> (i32, i32);
}

/// A group member as its holder has it.
pub(crate) struct Seen {
    /// The head it shows as, when known.
    pub name: Option<String>,
    /// The console's pin for its identity slot.
    pub pin: Option<Placement>,
    /// A session streams it.
    pub active: bool,
    /// The device (fingerprint hex) and the client's index of the screen it shows.
    pub screen: Option<(String, u8)>,
    /// Where the last pass left it.
    pub place: Option<(i32, i32)>,
    /// Made by the change this pass runs for.
    pub made: bool,
}

/// One group, as its holder hands it to a pass.
pub(crate) struct Group<'a> {
    /// The group's name, for the log.
    pub name: &'a str,
    pub seen: &'a [Seen],
    /// The display a mode switch replaces, left out of `seen`: its head, and where the last pass
    /// left it.
    pub left: Option<String>,
    pub left_place: Option<(i32, i32)>,
    /// Where the display the made one replaces sits, as an earlier pass read it.
    pub was: Option<Placement>,
    pub placing: Placing,
    /// Each display as if it had just connected, no place arranged by hand.
    pub fresh: bool,
    /// Put back the places the last passes left: the compositor dropped them.
    pub restore: bool,
    /// Whether a head that looks like ours outside the group is off the desk, asked once the
    /// heads are read: on Linux a create in flight's, on Windows one a REMOVE is taking away.
    pub ours_off_desk: &'a dyn Fn() -> bool,
}

/// What a pass leaves.
pub(crate) struct Placed {
    /// Each member of `seen`, read: where it is now and the scale it shows.
    pub at: Vec<Option<((i32, i32), f64)>>,
    /// The made member went unread.
    pub unread: bool,
    /// Where the display the made one replaces sits.
    pub was: Option<Placement>,
}

/// The size a screen still to build takes on a desktop: its mode where the desktop positions in
/// pixels, else the mode over the scale `kind`'s row starts it at.
pub(crate) fn unbuilt(placing: Placing, kind: crate::DisplayKind, a: &ScreenAsk) -> (i32, i32) {
    let scale = if placing.in_pixels {
        1.0
    } else {
        crate::Screen::predict(kind, (a.w, a.h), a.panel_mm)
    };
    let side = |px: u32| crate::layout::desktop_extent(i64::from(px), scale);
    (side(a.w), side(a.h))
}

/// One pass over `group`. `None` when the desktop listed no heads. A fresh pass takes every
/// display as new, every client's arrangement as changed, and no place as brought back by the
/// compositor.
pub(crate) fn pass(_one: &Arranging, desk: &mut dyn Desk, group: &Group) -> Option<Placed> {
    let seen = group.seen;
    let fresh = group.fresh;
    let restore = group.restore;
    let left: Vec<String> = group.left.iter().cloned().collect();
    let heads = match desk.heads() {
        Ok(heads) => heads,
        Err(e) => {
            tracing::debug!(group = group.name, error = %format!("{e:#}"), "display group not arranged: no head list");
            return None;
        }
    };
    // A name the read shows twice (a mode switch in flight, a shared identity) is left alone.
    let read = |name: &str| {
        let mut named = heads.iter().filter(|h| h.connector == name);
        match (named.next(), named.next()) {
            (Some(h), None) if h.enabled => Some(h),
            _ => None,
        }
    };
    let rect_of = |h: &PhysicalMonitor| {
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
    let restores = group.placing.brings_back && !fresh;
    // The display a mode switch replaces: read apart from the one replacing it, else where the
    // last pass left it. KWin brings the replaced place back itself, a by-hand one included.
    let was = (group.was)
        .or_else(|| (left.first().and_then(|n| read(n))).map(|h| Placement { x: h.x, y: h.y }))
        .or(group
            .left_place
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
                new: fresh || s.made,
                unused: !s.active && screen.is_some_and(|(d, _)| device_active(d)),
                screen,
                was: was.filter(|_| s.made).or_else(|| {
                    let recorded = s.place.filter(|_| restore);
                    recorded.map(|(x, y)| Placement { x, y })
                }),
            }
        })
        .collect();
    // An output that looks like ours outside the group is off the desk when the holder says so
    // (a create in flight places its own). Otherwise it is a screen on the desktop, like the
    // `HEADLESS-1` a headless sway starts with.
    let ours_off = (group.ours_off_desk)();
    let on_desk = |h: &&PhysicalMonitor| {
        let theirs = h.managed && ours_off && !names.contains(&h.connector.as_str());
        h.enabled && !theirs && !left.contains(&h.connector)
    };
    let lit: Vec<Rect> = (heads.iter().filter(on_desk))
        .filter(|h| !names.contains(&h.connector.as_str()))
        .map(rect_of)
        .collect();
    let unbuilt = |a: &ScreenAsk| desk.unbuilt(a);
    let desktop = Desktop {
        members: &members,
        clients: &clients,
        lit: &lit,
        restores,
        origin_is_primary: group.placing.origin_is_primary,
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
    if !ordered.is_empty() && group.placing.holds_others {
        let moved = |h: &&PhysicalMonitor| ordered.iter().any(|(n, ..)| *n == h.connector);
        let mut hold: Vec<(String, i32, i32)> = (heads.iter().filter(on_desk))
            .filter(|h| !moved(h))
            .map(|h| (h.connector.clone(), h.x, h.y))
            .collect();
        hold.sort_by_key(|&(_, x, y)| (x, y));
        ordered.splice(0..0, hold);
    }
    let placed = ordered.is_empty()
        || {
            let done = desk.place_heads(&ordered);
            if let Err(e) = &done {
                tracing::warn!(group = group.name, ?ordered, error = %format!("{e:#}"), "display group not arranged");
            } else {
                tracing::info!(group = group.name, ?ordered, "display group arranged");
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
    desk.note_places(&finals);
    Some(Placed {
        at: (at.iter().zip(&live))
            .map(|(a, l)| Some(((*a)?, l.as_ref()?.1)))
            .collect(),
        unread: (seen.iter().zip(&live)).any(|(s, l)| s.made && l.is_none()),
        was,
    })
}
