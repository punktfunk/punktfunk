//! The tree's nodes: how they are made, edited and laid out.
//!
//! A node is a taffy node, and what this crate knows of it is that node's context, so there is
//! one store and one handle. A node is made loose, then placed; placing one that already
//! stands somewhere moves it. Removing a node removes what is under it.
//!
//! Taffy lays out in design units. Each node's rectangle is kept in pixels, in the content of
//! the scroll around it, so scrolling moves no rectangle and needs no layout.

use super::Painted;
use crate::anim::{Entrance, Spring};
use crate::el::places::Places;
use crate::el::scroll::Scroll;
use crate::el::{Axis, Id, Plate};
use crate::theme::{Fonts, Frame, Tone, Type};
use crate::widgets::SOFT_EDGE;
use skia_safe::Rect;
use taffy::{
    AlignItems, AvailableSpace, Dimension, Display, FlexDirection, LengthPercentage,
    LengthPercentageAuto, NodeId, Overflow, Size, Style, TaffyTree, TraversePartialTree,
};

/// What a node is.
pub(crate) enum Kind {
    Column,
    Row,
    /// A box that scrolls down its children. It takes its size from its parent.
    Scroll(Scrolled),
    /// Draws itself. `None` until its painter is set.
    Paint(Option<Painted>),
    /// A paragraph. What it says is its child [`Kind::Str`].
    Text(Type, Tone),
    /// The words of the [`Kind::Text`] around it, whose style it carries for the measuring.
    Str(String, Type, Tone),
    /// Holds a place for nodes that may come. It takes no room.
    Gap,
}

impl Kind {
    fn style(&self) -> Style {
        // A box is as large as what it holds; `Attr::Grow` is what lets it give way.
        let mut s = Style {
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            ..Style::default()
        };
        match self {
            Kind::Row => s.flex_direction = FlexDirection::Row,
            Kind::Scroll(_) => s.overflow.y = Overflow::Scroll,
            // A paragraph wraps where its parent ends.
            Kind::Text(..) | Kind::Str(..) => s.flex_shrink = 1.0,
            Kind::Gap => s.display = Display::None,
            Kind::Column | Kind::Paint(_) => {}
        }
        s
    }
}

/// A scroll between frames.
pub(crate) struct Scrolled {
    pub(super) scroll: Scroll,
    /// It keeps the focused node in view. A finger's drag lets go until focus moves.
    pub(super) follow: bool,
    /// How deep its edges fade, px.
    pub(super) soft: f32,
}

impl Default for Scrolled {
    fn default() -> Scrolled {
        Scrolled {
            scroll: Scroll::default(),
            follow: true,
            soft: 0.0,
        }
    }
}

/// One property of a node. A length is in design units, and `None` puts back what the node
/// has when nobody sets it.
pub(crate) enum Attr {
    Width(Option<f32>),
    MaxWidth(Option<f32>),
    Height(Option<f32>),
    /// As wide as its parent.
    Fill(bool),
    /// Takes the room its siblings leave, and no more.
    Grow(bool),
    /// Between two children.
    Gap(Option<f32>),
    /// Children stand in the middle of the cross axis.
    Center(bool),
    /// Keeps the margin every screen shares at its left and right ([`Frame::edge`]).
    Edge(bool),
    /// Focus can rest on it, on a plate with this corner.
    Focusable(Option<f32>),
    /// What a screen reader says for it.
    Label(Option<String>),
    Painter(Option<Painted>),
    Style(Type),
    Tone(Tone),
}

pub(super) struct Node {
    pub(super) kind: Kind,
    /// What the owner calls it ([`Tree::name`]).
    pub(super) name: usize,
    pub(super) listens: Vec<&'static str>,
    pub(super) focusable: Option<f32>,
    pub(super) label: Option<String>,
    edge: bool,
    /// As laid out, px, from the root's corner, in the content of `scroll`.
    pub(super) rect: Rect,
    /// The scroll it stands in.
    pub(super) scroll: Option<NodeId>,
    /// How far it has gone to its focused look, 0–1.
    pub(super) lit: f64,
}

/// What a layout was made for: the size in design units, the scale, the shared margin, and the
/// language, which picks the shapes of Han characters.
#[derive(Clone, Copy, PartialEq)]
struct Room {
    size: (f32, f32),
    k: f64,
    edge: f32,
    language: &'static str,
}

/// What a frame did, or what has been done toward the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))] // Tests read it; a frame counts either way.
pub(crate) struct Work {
    pub(crate) edits: usize,
    pub(crate) layouts: usize,
}

pub(crate) struct Tree {
    pub(super) nodes: TaffyTree<Node>,
    root: NodeId,
    room: Option<Room>,
    /// An edit since the last layout may have changed a size.
    dirty: bool,
    /// The focus targets and the scrolls, in tree order; `None` once an edit moved one.
    pub(super) order: Option<Order>,
    pub(super) places: Places,
    /// The root's corner in the last frame, px.
    pub(super) origin: (f32, f32),
    pub(super) focus: Option<NodeId>,
    pub(super) plate: Plate,
    /// The scroll a finger is dragging.
    pub(super) dragging: Option<NodeId>,
    /// The recoil of a refused move, design units.
    pub(super) bump: Spring,
    pub(super) age: f64,
    /// The nodes arriving, from the first frame until the last of them has.
    pub(super) entrance: Option<Entrance>,
    /// Nothing has been drawn yet: the first frame lands every motion at once.
    pub(super) fresh: bool,
    pub(super) work: Work,
    /// The last frame's.
    pub(super) done: Work,
}

#[derive(Default)]
pub(super) struct Order {
    pub(super) targets: Vec<NodeId>,
    pub(super) scrolls: Vec<NodeId>,
}

/// The name a node has in the parts shared with [`crate::el`].
pub(super) fn id(node: NodeId) -> Id {
    Id(node.into())
}

impl Default for Tree {
    fn default() -> Tree {
        let mut nodes = TaffyTree::new();
        // Painters take fractional rects; rounding would move a row by up to half a pixel.
        nodes.disable_rounding();
        let root = leaf(&mut nodes, Kind::Column);
        Tree {
            nodes,
            root,
            room: None,
            dirty: true,
            order: None,
            places: Places::default(),
            origin: (0.0, 0.0),
            focus: None,
            plate: Plate::default(),
            dragging: None,
            bump: Spring::rest(0.0),
            age: 0.0,
            entrance: None,
            fresh: true,
            work: Work::default(),
            done: Work::default(),
        }
    }
}

fn leaf(nodes: &mut TaffyTree<Node>, kind: Kind) -> NodeId {
    let style = kind.style();
    let node = Node {
        kind,
        name: 0,
        listens: Vec::new(),
        focusable: None,
        label: None,
        edge: false,
        rect: Rect::new_empty(),
        scroll: None,
        lit: 0.0,
    };
    nodes
        .new_leaf_with_context(style, node)
        .expect("make a node")
}

impl Tree {
    /// The node everything stands in: a column as large as the frame.
    pub(crate) fn root(&self) -> NodeId {
        self.root
    }

    /// A loose node, for [`Self::append`] or an insert to place.
    pub(crate) fn create(&mut self, kind: Kind) -> NodeId {
        self.work.edits += 1;
        leaf(&mut self.nodes, kind)
    }

    /// What the last frame did.
    #[cfg(test)]
    pub(crate) fn last(&self) -> Work {
        self.done
    }

    /// `name` is what a [`super::Fire`] is called with for `node`.
    pub(crate) fn name(&mut self, node: NodeId, name: usize) {
        self.node_mut(node).name = name;
    }

    /// Places `node` last in `parent`.
    pub(crate) fn append(&mut self, parent: NodeId, node: NodeId) {
        self.detach(node);
        self.place(parent, node, self.nodes.child_count(parent));
    }

    /// Places `node` beside `at`: before it, or `after` it.
    pub(crate) fn insert(&mut self, at: NodeId, node: NodeId, after: bool) {
        self.detach(node);
        let parent = self.nodes.parent(at).expect("a node to insert beside");
        let index = (0..self.nodes.child_count(parent)).position(|i| self.child(parent, i) == at);
        self.place(parent, node, index.expect("a sibling") + usize::from(after));
    }

    fn detach(&mut self, node: NodeId) {
        if let Some(from) = self.nodes.parent(node) {
            self.nodes.remove_child(from, node).expect("take a child");
        }
    }

    fn place(&mut self, parent: NodeId, node: NodeId, index: usize) {
        self.work.edits += 1;
        self.touched();
        (self.nodes)
            .insert_child_at_index(parent, index, node)
            .expect("insert a child");
        let worded = match self.node(parent).kind {
            Kind::Text(style, tone) => Some((style, tone)),
            _ => None,
        };
        if let Kind::Str(words, style, tone) = &mut self.node_mut(node).kind {
            debug_assert!(worded.is_some(), "words outside a text: {words:?}");
            if let Some(worded) = worded {
                (*style, *tone) = worded;
            }
        }
    }

    /// Removes `node` and all it holds.
    pub(crate) fn remove(&mut self, node: NodeId) {
        self.work.edits += 1;
        self.touched();
        self.forget(node);
    }

    fn forget(&mut self, node: NodeId) {
        for i in (0..self.nodes.child_count(node)).rev() {
            self.forget(self.child(node, i));
        }
        // The focused node leaves its rectangle, for the next focus to be the nearest to it.
        if self.focus != Some(node) {
            self.places.placed.retain(|p| p.id != id(node));
        }
        self.nodes.remove(node).expect("remove a node");
    }

    pub(crate) fn set(&mut self, node: NodeId, attr: Attr) {
        self.work.edits += 1;
        let length = |v: Option<f32>| v.map_or(Dimension::auto(), Dimension::length);
        match attr {
            Attr::Width(v) => self.restyle(node, |s| s.size.width = length(v)),
            Attr::MaxWidth(v) => self.restyle(node, |s| {
                s.max_size.width =
                    v.map_or(LengthPercentageAuto::auto(), LengthPercentageAuto::length)
            }),
            Attr::Height(v) => self.restyle(node, |s| s.size.height = length(v)),
            Attr::Fill(on) => self.restyle(node, |s| {
                s.size.width = match on {
                    true => Dimension::percent(1.0),
                    false => Dimension::auto(),
                }
            }),
            Attr::Grow(on) => self.restyle(node, |s| {
                (s.flex_grow, s.flex_shrink, s.flex_basis) = match on {
                    true => (1.0, 1.0, Dimension::length(0.0)),
                    false => (0.0, 0.0, Dimension::auto()),
                }
            }),
            Attr::Gap(v) => self.restyle(node, |s| {
                let gap = LengthPercentage::length(v.unwrap_or_default());
                s.gap = Size {
                    width: gap,
                    height: gap,
                };
            }),
            Attr::Center(on) => {
                self.restyle(node, |s| {
                    s.align_items = match on {
                        true => AlignItems::CENTER,
                        false => AlignItems::NORMAL,
                    }
                });
            }
            Attr::Edge(on) => {
                self.node_mut(node).edge = on;
                self.dirty = true;
            }
            Attr::Focusable(corner) => {
                self.node_mut(node).focusable = corner;
                self.order = None;
            }
            Attr::Label(label) => self.node_mut(node).label = label,
            Attr::Painter(painter) => {
                self.node_mut(node).kind = Kind::Paint(painter);
                self.resized(node);
            }
            Attr::Style(style) => self.reword(node, |s, _| *s = style),
            Attr::Tone(tone) => self.reword(node, |_, t| *t = tone),
        }
    }

    /// Changes a text's style in it and in the words it holds.
    fn reword(&mut self, node: NodeId, change: impl Fn(&mut Type, &mut Tone) + Copy) {
        for i in 0..self.nodes.child_count(node) {
            self.reword(self.child(node, i), change);
        }
        if let Kind::Text(style, tone) | Kind::Str(_, style, tone) = &mut self.node_mut(node).kind {
            change(style, tone);
            self.resized(node);
        }
    }

    pub(crate) fn set_text(&mut self, node: NodeId, words: &str) {
        self.work.edits += 1;
        if let Kind::Str(old, ..) = &mut self.node_mut(node).kind {
            words.clone_into(old);
            self.resized(node);
        }
    }

    /// Whether `node` listens for the [`super::Event`] called `event`.
    pub(crate) fn listen(&mut self, node: NodeId, event: &'static str, on: bool) {
        self.work.edits += 1;
        let listens = &mut self.node_mut(node).listens;
        listens.retain(|e| *e != event);
        if on {
            listens.push(event);
        }
    }

    pub(crate) fn child(&self, node: NodeId, i: usize) -> NodeId {
        self.nodes.child_at_index(node, i).expect("a child")
    }

    pub(super) fn node(&self, node: NodeId) -> &Node {
        self.nodes.get_node_context(node).expect("a live node")
    }

    pub(super) fn node_mut(&mut self, node: NodeId) -> &mut Node {
        self.nodes.get_node_context_mut(node).expect("a live node")
    }

    fn restyle(&mut self, node: NodeId, change: impl FnOnce(&mut Style)) {
        let mut style = self.nodes.style(node).expect("a live node").clone();
        change(&mut style);
        self.nodes.set_style(node, style).expect("a live node");
        self.dirty = true;
    }

    /// `node` may measure another size than it did.
    fn resized(&mut self, node: NodeId) {
        self.nodes.mark_dirty(node).expect("a live node");
        self.dirty = true;
    }

    /// A node came, went or moved.
    fn touched(&mut self) {
        self.dirty = true;
        self.order = None;
    }

    /// Lays the nodes out to fill `size` pixels, when an edit or the room asks for it.
    pub(super) fn layout(&mut self, ui: &Frame, fonts: &Fonts, size: (f32, f32), k: f64) {
        let room = Room {
            size: (size.0 / k as f32, size.1 / k as f32),
            k,
            edge: (ui.edge(k) / k) as f32,
            language: pf_l10n::language(),
        };
        if !self.dirty && self.room == Some(room) {
            return;
        }
        let rescaled = (self.room).is_none_or(|r| r.k != k || r.language != room.language);
        self.fit(self.root, room.edge, rescaled);
        let (width, height) = room.size;
        self.restyle(self.root, |s| {
            s.size = Size {
                width: Dimension::length(width),
                height: Dimension::length(height),
            }
        });
        let space = Size {
            width: AvailableSpace::Definite(width),
            height: AvailableSpace::Definite(height),
        };
        (self.nodes)
            .compute_layout_with_measure(self.root, space, |input, _, node, style| {
                taffy::compute_leaf_layout(
                    input,
                    style,
                    |_, _| 0.0,
                    |known, space| {
                        let width = known.width.or(space.width.into_option());
                        let (w, h) =
                            node.map_or((0.0, 0.0), |n| measure(&n.kind, ui, fonts, k, width));
                        Size {
                            width: known.width.unwrap_or(w),
                            height: known.height.unwrap_or(h),
                        }
                    },
                )
            })
            .expect("lay the tree out");
        self.settle(self.root, (0.0, 0.0), None, k as f32);
        self.room = Some(room);
        self.dirty = false;
        self.work.layouts += 1;
    }

    /// Gives every node that keeps the shared margin its width, and has every node measured
    /// again when `all`.
    fn fit(&mut self, node: NodeId, edge: f32, all: bool) {
        for i in 0..self.nodes.child_count(node) {
            self.fit(self.child(node, i), edge, all);
        }
        let margin = LengthPercentage::length(if self.node(node).edge { edge } else { 0.0 });
        if self.nodes.style(node).expect("a live node").padding.left != margin {
            self.restyle(node, |s| {
                (s.padding.left, s.padding.right) = (margin, margin);
            });
        }
        if all {
            self.resized(node);
        }
    }

    /// Reads `node` and all it holds back from taffy, its parent standing at `at`.
    fn settle(&mut self, node: NodeId, at: (f32, f32), scroll: Option<NodeId>, k: f32) {
        let l = *self.nodes.layout(node).expect("a laid-out node");
        let rect = Rect::from_xywh(
            at.0 + l.location.x * k,
            at.1 + l.location.y * k,
            l.size.width * k,
            l.size.height * k,
        );
        let n = self.node_mut(node);
        (n.rect, n.scroll) = (rect, scroll);
        let mut inner = scroll;
        if let Kind::Scroll(s) = &mut n.kind {
            let past = (l.scrollable_overflow_rect.bottom() - l.size.height) * k;
            s.scroll
                .lay_out(Axis::Vertical, rect.height(), past.max(0.0));
            s.soft = SOFT_EDGE as f32 * k;
            inner = Some(node);
        }
        for i in 0..self.nodes.child_count(node) {
            self.settle(self.child(node, i), (rect.left, rect.top), inner, k);
        }
    }

    /// Lists the focus targets and the scrolls again, once an edit has moved one.
    pub(super) fn listed(&mut self) -> &Order {
        if self.order.is_none() {
            let mut order = Order::default();
            self.list(self.root, &mut order);
            self.order = Some(order);
        }
        self.order.as_ref().expect("just listed")
    }

    /// The focus targets in tree order, as last [`Self::listed`].
    pub(super) fn targets(&self) -> &[NodeId] {
        self.order.as_ref().map_or(&[], |o| &o.targets)
    }

    fn list(&self, node: NodeId, order: &mut Order) {
        let n = self.node(node);
        if n.focusable.is_some() {
            order.targets.push(node);
        }
        if let Kind::Scroll(_) = n.kind {
            order.scrolls.push(node);
        }
        for i in 0..self.nodes.child_count(node) {
            self.list(self.child(node, i), order);
        }
    }
}

/// The size a node without children wants, design units, at most `width` wide.
fn measure(kind: &Kind, ui: &Frame, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
    match kind {
        Kind::Paint(Some(p)) => p.painter.measure(fonts, k, width),
        Kind::Str(words, style, tone) => {
            let font = fonts.at(*style, k);
            // A pixel over the advance, so that rounding never wraps a line that fits.
            let whole = (font.measure(words).ceil() + 1.0) / k as f32;
            let w = width.map_or(whole, |w| w.min(whole));
            let h = font.leading_height(words, ui.ink(*tone), f64::from(w) * k);
            (w, (h / k) as f32)
        }
        _ => (0.0, 0.0),
    }
}
