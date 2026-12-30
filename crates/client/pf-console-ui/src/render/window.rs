//! A window: a long run of items, all of one length, that holds nodes for a few of them.
//!
//! It is told how many items there are and how long each is, so it is as long as all of them, and
//! what scrolls it scrolls as far as they go. Its owner puts items in it, each at its own place
//! ([`super::Attr::At`]). A column of a grid's rows is a window too: an item is then one row, and
//! the row says how many columns it has.
//!
//! Each frame the tree looks which items show. Once one of them is not held, the window asks its
//! owner for a [`Span`] ([`super::Event::Range`]) that reaches half a view further each way, so
//! scrolling edits nothing and lays nothing out until it leaves what is held. The window asks before
//! the frame paints, and what comes of it is in the same frame ([`Tree::aim`]). The item with focus
//! stays held wherever it is ([`Span::with`]).

use super::motion::stands;
use super::tree::{Kind, Tree};
use super::{Event, Fire};
use skia_safe::Rect;
use taffy::NodeId;

/// What a window knows of its items.
#[derive(Default)]
pub(crate) struct Windowed {
    pub(super) count: usize,
    /// How long an item is, design units.
    pub(super) extent: f32,
    /// From one item to the next, px, as last laid out.
    pub(super) pitch: f32,
    /// What it last asked for.
    asked: Option<Span>,
}

/// The items `from..to` of a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) from: usize,
    pub(crate) to: usize,
}

impl Span {
    /// The items to hold in a window of `count` while the one with focus is `on`: these, that one,
    /// and the one at each side of it for a step to reach. In order, each once.
    #[allow(dead_code)] // A component names what it needs.
    pub(crate) fn with(self, on: usize, count: usize) -> impl Iterator<Item = usize> {
        let (from, to) = (on.saturating_sub(1), on + 2);
        let own = self.from..self.to;
        let before = from..to.min(own.start);
        let after = from.max(own.end)..to;
        (before.chain(own).chain(after)).filter(move |i| *i < count)
    }
}

impl Tree {
    /// Has each window ask for the items it needs, where the scrolls stand now, once each node knows
    /// the room it has.
    pub(super) fn ask(&mut self, fire: Fire) {
        if self.deaf() {
            return;
        }
        self.tell_rooms(fire);
        for i in 0..self.listed().windows.len() {
            let window = self.listed().windows[i];
            let Some(span) = self.wanted(window) else {
                continue;
            };
            if let Kind::Window(w) = &mut self.node_mut(window).kind {
                w.asked = Some(span);
            }
            self.fire(window, Event::Range(span), fire);
        }
    }

    /// Tells each node that listens for it how large the layout made it, how much of it shows and how
    /// far it is scrolled, once that changed.
    fn tell_rooms(&mut self, fire: Fire) {
        for i in 0..self.listed().rooms.len() {
            let node = self.listed().rooms[i];
            let l = self.nodes.layout(node).expect("a laid-out node");
            let k = self.scale();
            let inside = |all: f32, a: f32, b: f32| f64::from(all - a - b) / k;
            let (size, air) = (l.size, l.padding);
            let room = (
                inside(size.width, air.left, air.right),
                inside(size.height, air.top, air.bottom),
            );
            if self.node_mut(node).heard.replace(room) != Some(room) {
                self.fire(node, Event::Room(room), fire);
            }
            let shows = self.above_end(node);
            if self.node_mut(node).shows.replace(shows) != Some(shows) {
                self.fire(node, Event::Shows(shows), fire);
            }
            let Some(s) = self.scrolled(node) else {
                continue;
            };
            let past = s.offset().0;
            if s.told.replace(past) != Some(past) {
                self.fire(node, Event::Scrolled(f64::from(past) / k), fire);
            }
        }
    }

    /// How much of `node` stands above the lower end of the scroll it is in, design units.
    fn above_end(&self, node: NodeId) -> f64 {
        let at = stands(&self.nodes, node, None).0;
        let around = self.node(node).scroll;
        let end = around.map_or(at.bottom, |s| stands(&self.nodes, s, None).0.bottom);
        f64::from((end - at.top).clamp(0.0, at.height())) / self.scale()
    }

    fn is_page(&self, scroll: NodeId) -> bool {
        matches!(&self.node(scroll).kind, Kind::Scroll(s) if s.page.is_some())
    }

    /// What `window` has to hold, where that is not what it asked for last.
    fn wanted(&self, window: NodeId) -> Option<Span> {
        let Kind::Window(w) = &self.node(window).kind else {
            return None;
        };
        let mut view = Rect::from_size(self.room_size()?);
        let mut around = self.node(window).scroll;
        while let Some(scroll) = around {
            let mut shows = stands(&self.nodes, scroll, None).0;
            if let Some(all) = self.canvas.filter(|_| self.is_page(scroll)) {
                for part in [&mut shows, &mut view] {
                    part.top = part.top.min(all.top);
                    part.bottom = part.bottom.max(all.bottom);
                }
            }
            if !view.intersect(shows) {
                return None;
            }
            around = self.node(scroll).scroll;
        }
        let (at, scale) = stands(&self.nodes, window, None);
        let pitch = w.pitch * scale;
        let item = |y: f32| ((y - at.top) / pitch).max(0.0);
        let span = |more: f32| Span {
            from: (item(view.top - more).floor() as usize).min(w.count),
            to: (item(view.bottom + more).ceil() as usize).min(w.count),
        };
        let shown = span(0.0);
        let held = |s: Span| s.from <= shown.from && shown.to <= s.to;
        if shown.from >= shown.to || w.asked.is_some_and(held) {
            return None;
        }
        Some(span(view.height() / 2.0))
    }
}
