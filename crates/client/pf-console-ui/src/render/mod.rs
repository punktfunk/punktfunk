//! The tree a screen is drawn from. It lives between frames: whoever owns it edits its nodes
//! ([`Tree::create`], [`Tree::set`], [`Tree::remove`]), and every frame draws what stands
//! ([`Tree::frame`]). A frame lays out only when an edit or a new size asks for it.
//!
//! The tree also keeps what moves by itself: the focus and its plate, each scroll's offset,
//! how far each node has gone to its focused look, each value on its way to a goal ([`To`]), and
//! the clock of the painters that read one ([`Painter::reads_clock`]). It takes a node in and sees
//! it out too: an owner says that it is there no more, and the tree has it go ([`Attr::Shown`]).
//! An input goes in through [`Tree::menu`] or [`Tree::pointer`]. The tree names the node that
//! takes it and the [`Event`], and answers with the pulse of a move it made on its own.
//!
//! What it draws comes from [`Painter`]s, which hold data and no state. Sizes and places in an
//! [`Attr`] are design units; the tree turns them into pixels. What stands still stands on whole
//! ones, so that its edges are sharp: each side of a node on the one nearest to its place, each
//! scroll, and each node that its own motion took somewhere.

#[allow(dead_code)] // The console asks a screen that has a text field.
mod field;
mod flight;
mod focus;
mod input;
mod motion;
mod move_children;
mod paint;
pub(crate) mod places;
mod scope;
pub(crate) mod scroll;
#[cfg(test)]
mod tests;
mod tree;
mod window;

#[allow(unused_imports)] // A component names what it needs.
pub(crate) use field::{Field, Input};
pub(crate) use flight::Lends;
#[cfg(test)]
pub(crate) use focus::{cut_plates, drawn, frame_begins};
pub(crate) use focus::{
    plate_on, score, OUTSET as PLATE_OUTSET, SHADOW_REACH as PLATE_SHADOW_REACH,
};
pub(crate) use focus::{Form, Group, Plate};
#[allow(unused_imports)] // As above.
pub(crate) use motion::{Absent, Enter, Moves, Numbers, Recoil, Speed, To};
pub(crate) use places::Id;
#[allow(unused_imports)] // As above.
pub(crate) use scope::{FadesAs, Mounted, ScopeKey};
pub(crate) use scroll::Axis;
#[cfg(test)]
pub(crate) use tree::Work;
#[allow(unused_imports)] // As above.
pub(crate) use tree::{Align, Attr, Follow, Kind, Most, Page, Pin, RunsOn, Tight, Tree};
pub(crate) use window::Span;

use crate::anim::{Entrance, EntranceAt, Spring};
use crate::input::Key;
use crate::pointer::PointerKind;
use crate::theme::{Fonts, Frame, W};
use pf_client_core::menu_nav::MenuDir;
use punktfunk_core::quic::v2::msg::Zeroizing;
use skia_safe::{Canvas, Rect};
use std::any::Any;
use std::rc::Rc;

/// What happened to a node.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Event {
    /// OK or a tap on it. In a view with nothing to focus, OK, for the first that listens.
    Activate,
    /// A click or a tap on it, where that does something else than OK. It is an [`Event::Activate`]
    /// where the node has no listener that acts on this.
    Press,
    /// A direction, before focus looks for a node that way.
    Move(MenuDir),
    /// A shoulder button or a page key, before focus goes along a row: −1 back, 1 forward.
    Jump(isize),
    /// Focus arrived on it: a person moved it here, or it landed here on its own, as the first
    /// target or in place of one that went.
    Focus,
    /// Focus left it, for another node or for what is no node of the tree. A node that is gone hears
    /// nothing.
    Blur,
    /// It is its scroll's current target ([`Tree::current`]), and as good as stands: neither its own
    /// motion nor the scroll has [`motion::LEFT`] of a step to go. Once for each time it becomes
    /// current.
    Rest,
    /// A mouse wheel turned by one notch, down or with a negative count up, while focus is on it or
    /// in it. Without a listener focus steps that way.
    Wheel(isize),
    /// It is a window ([`window`]), and what shows of it needs these items.
    Range(Span),
    /// A layout gave it this width and height inside its padding, design units, and it had others
    /// before or none. What it then shows is in the same frame: a component that lays out by the
    /// room it has hears of that here.
    Room((f64, f64)),
    /// So much of its height, from its top down, stands above the lower end of its scroll, design
    /// units, and it was more or less before. What it then shows is in the same frame.
    Shows(f64),
    /// It is a scroll that goes sideways, and so much of what it holds is past its left side, design
    /// units, where it was more or less before. What it then shows is in the same frame.
    Scrolled(f64),
    /// The pad's second verb, on what has focus.
    Secondary,
    /// The pad's third verb, on what has focus.
    Tertiary,
    /// ☰, on what has focus.
    Menu,
    /// ⧉, on what has focus.
    View,
    /// A trigger, on what has focus: −1 the left one, 1 the right.
    Page(isize),
    Back,
    /// The stick is held toward this sixth of a circle, from the top on clockwise, or it is let go.
    /// Who listens hears it wherever focus is, also from behind a modal node: a stick that went out
    /// before that came can be let go under it.
    Sector(Option<u8>),
    /// A key of a keyboard, for the open text field ([`Attr::Input`]).
    Key(Key),
    /// What a person typed or an input method committed, for the open text field.
    Text(Zeroizing<String>),
    /// An input method's text in progress, in place of the last. Empty ends it.
    Preedit(String),
    /// The mouse or a finger's tap, before the tree acts on it.
    Pointer(Touched),
}

impl Event {
    /// The name a node listens for it by ([`Tree::listen`]).
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Event::Activate => "activate",
            Event::Press => "press",
            Event::Move(_) => "move",
            Event::Jump(_) => "jump",
            Event::Focus => "focus",
            Event::Blur => "blur",
            Event::Rest => "rest",
            Event::Wheel(_) => "wheel",
            Event::Range(_) => "range",
            Event::Room(_) => "room",
            Event::Shows(_) => "shows",
            Event::Scrolled(_) => "scrolled",
            Event::Secondary => "secondary",
            Event::Tertiary => "tertiary",
            Event::Menu => "menu",
            Event::View => "view",
            Event::Page(_) => "page",
            Event::Back => "back",
            Event::Sector(_) => "sector",
            Event::Key(_) => "key",
            Event::Text(_) => "text",
            Event::Preedit(_) => "preedit",
            Event::Pointer(_) => "pointer",
        }
    }
}

/// A pointer as one node meets it, for a slider's track or a ring. Design units, from the node's
/// corner. A node that took a press gets every move until the release, also from outside of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Touched {
    /// [`PointerKind::Press`], [`PointerKind::LongPress`], [`PointerKind::Move`],
    /// [`PointerKind::Release`] or [`PointerKind::Cancel`].
    pub(crate) kind: PointerKind,
    pub(crate) x: f64,
    pub(crate) y: f64,
    /// The node's size.
    pub(crate) width: f64,
    pub(crate) height: f64,
    /// Which part of what the node draws is under it ([`Painter::parts`]).
    pub(crate) part: Option<usize>,
}

/// Hands an event to the listener of the node with this [`Tree::name`]. `true` when the
/// listener acted on it.
pub(crate) type Fire<'a> = &'a mut dyn FnMut(usize, Event) -> bool;

/// What a node was set to before a step on it, on its way out ([`Attr::Value`]).
#[derive(Clone, Copy)]
pub(crate) struct Swap<'a> {
    pub(crate) was: &'a str,
    /// The way of the step: 1 for right, down and OK, −1 for left and up.
    pub(crate) way: f64,
    /// How far the new setting is from its place, in steps, and how far it was when it set out.
    pub(crate) left: f64,
    pub(crate) from: f64,
}

/// How a node stands this frame: what its painter draws it by, beside its own data.
#[derive(Clone, Copy)]
pub(crate) struct Look<'a> {
    /// The node's rectangle with its left and right side where the layout has them, which may be
    /// between two pixels. Words are fitted to this: `rect` may be up to a pixel narrower than they
    /// measured.
    pub(crate) room: Rect,
    /// The room of the scroll around it, where that is on the canvas now, or of the whole tree: what
    /// a heading keeps to that stays in view while the cards under it scroll by.
    pub(crate) view: Rect,
    /// How far it has gone to its focused look, 0–1.
    pub(crate) focus: f64,
    /// It has focus: what changes at once and not by [`Self::focus`].
    pub(crate) on: bool,
    /// How much is left of a press on it, 1–0. It fades, also under Reduce Motion.
    pub(crate) pressed: f64,
    /// How far it, or a node around it, has arrived ([`Enter::Row`], [`Enter::Drawn`]).
    pub(crate) arrived: EntranceAt,
    /// [`Self::arrives`]
    pub(crate) line: Option<(Entrance, f64)>,
    /// How strong it stands, 0–1, with all around it. A painter draws as if whole, and what it draws
    /// fades as a layer, unless it [`Painter::fades`].
    pub(crate) strength: f32,
    /// How far the recoil of a refused move has it along the axis of the move, px
    /// ([`Recoil::Each`]).
    pub(crate) recoil: f64,
    /// The number it, or the nearest node around it with one, was given a goal for, on its way:
    /// where a knob or a cursor stands.
    pub(crate) number: Option<f64>,
    /// Its own numbers, in the order of their goals ([`Numbers`]).
    pub(crate) numbers: &'a [Spring],
    /// What of it is on its way from page to page, so that it leaves that out ([`Lends`]).
    pub(crate) lent: [bool; 3],
    pub(crate) swap: Option<Swap<'a>>,
    /// How far under it the next sheet starts, px, for what is lifted out of its place to stand over
    /// that ([`Attr::Lifts`]).
    pub(crate) to_sheet: Option<f32>,
    /// The time, seconds ([`Tree::clock`]), and how long the node has been there: 0 in its first
    /// frame. Both stay 0 for a painter that does not say it reads them ([`Painter::reads_clock`]).
    pub(crate) t: f64,
    pub(crate) age: f64,
}

impl Look<'_> {
    /// Without focus, and at rest.
    pub(crate) const STILL: Look<'static> = Look {
        room: Rect {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        },
        view: Rect {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        },
        focus: 0.0,
        on: false,
        pressed: 0.0,
        arrived: EntranceAt::SETTLED,
        line: None,
        strength: 1.0,
        recoil: 0.0,
        number: None,
        numbers: &[],
        lent: [false; 3],
        swap: None,
        to_sheet: None,
        t: 0.0,
        age: 0.0,
    };

    /// How far a card has arrived that is `steps` from the first one of its row ([`Enter::Line`]).
    pub(crate) fn arrives(&self, steps: usize) -> EntranceAt {
        self.line
            .map_or(EntranceAt::SETTLED, |(all, age)| all.at(steps, age))
    }

    /// `ui` as strong as it stands, for a painter that [`Painter::fades`]. `None` where it is whole.
    pub(crate) fn faded(&self, ui: &Frame) -> Option<Frame> {
        (self.strength < 1.0).then(|| ui.dim(self.strength))
    }
}

/// Measures and draws one node from data it owns. It holds no state between frames, and
/// `paint` allocates nothing.
pub(crate) trait Painter {
    /// The size it wants, design units. `width` is the width it is given, where that is known.
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32);

    /// Whether it draws from [`Look::t`] or [`Look::age`], as a spinner does. While a person can see
    /// it the tree then draws every frame. `reduced`: under Reduce Motion a pulse answers `false` and
    /// stands still, and a spinner that is the only sign of life turns on.
    fn reads_clock(&self, _reduced: bool) -> bool {
        false
    }

    /// It draws itself as strong as [`Look::strength`] has it. It then fades without a layer, which a page
    /// full of covers cannot have one each of.
    fn fades(&self) -> bool {
        false
    }

    /// It is words, or a logo in their place: it draws the same wherever it has room. So on its way from
    /// page to page ([`Attr::FliesAs`]) what both pages have alike is drawn once.
    fn is_words(&self) -> bool {
        false
    }

    /// What such words or such a logo say in a place `high` design units high, where that is one line, and
    /// how heavy the words are set: what is the same on both pages goes as one drawing, whatever its size on
    /// each. The same words in another weight turn into that all the way.
    fn says(&self, _high: f64) -> Option<(String, Option<W>)> {
        None
    }

    /// Draws it in `rect` on its way from page to page. In its page it is `own` large, px: words whose
    /// size differs on the two pages grow or shrink with `rect`.
    #[allow(clippy::too_many_arguments)]
    fn paint_aloft(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        _own: (f32, f32),
        k: f64,
        look: &Look,
    ) {
        self.paint(canvas, ui, fonts, rect, k, look);
    }

    /// What a press on it tells apart, as the keys in a row of hints: a rectangle each, design units
    /// from its corner, where it is `size` large and stands as `look` has it. Where two lie over each
    /// other the last one counts, as on the canvas. Asked only of a node that listens for a pointer
    /// ([`Touched::part`]).
    fn parts(&self, _fonts: &Fonts, _k: f64, _size: (f64, f64), _look: &Look) -> Vec<Rect> {
        Vec::new()
    }

    /// Where a target lies: there a pointer finds it and the focus plate goes. It is `rect`, unless
    /// what shows of the target is drawn elsewhere.
    fn lies(&self, rect: Rect, _k: f64, _look: &Look) -> Rect {
        rect
    }

    /// Draws what it stands on, before [`Self::paint`]: glass of its own, or a blur of what lies there. As
    /// one painter makes way for the next, only what the two paint fades in layers, which a blur cannot
    /// see through.
    fn ground(&self, _: &Canvas, _: &Frame, _rect: Rect, _k: f64, _: &Look) {}

    /// Draws it in `rect`, device pixels.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look);
}

/// A [`Painter`] of any type, equal to another when both are of one type and equal in it.
#[derive(Clone)]
pub(crate) struct Painted {
    painter: Rc<dyn Painter>,
    /// The same value as `painter`, which cannot be downcast.
    data: Rc<dyn Any>,
    same: fn(&dyn Any, &dyn Any) -> bool,
}

impl Painted {
    pub(crate) fn new<P: Painter + PartialEq + 'static>(painter: P) -> Painted {
        let painter = Rc::new(painter);
        Painted {
            painter: painter.clone(),
            data: painter,
            same: |a, b| a.downcast_ref::<P>() == b.downcast_ref::<P>(),
        }
    }
}

impl PartialEq for Painted {
    fn eq(&self, other: &Painted) -> bool {
        (self.same)(&*self.data, &*other.data)
    }
}
