//! The tree's nodes: how they are made, edited and laid out.
//!
//! A node is a taffy node, and what this crate knows of it is that node's context, so there is
//! one store and one handle. A node is made loose, then placed; placing one that already
//! stands somewhere moves it. Removing a node removes what is under it, once that has left
//! ([`Tree::remove`]).
//!
//! A node keeps its lengths in design units, and [`Tree::layout`] hands taffy pixels: scaling
//! what taffy answers instead would land an edge a rounding error off its pixel, which shows. Each
//! node's rectangle lies in the content of the scroll around it, so scrolling moves no
//! rectangle and needs no layout.

use super::flight::{Flights, Lends};
use super::motion::{laid_out, Absent, Enter, Motion, Moved, Moves, Numbers, Recoil, To};
use super::move_children::Noted;
use super::places::Places;
use super::scope::{FadesAs, Mounted};
use super::scroll::Scroll;
use super::window::Windowed;
use super::{Axis, Form, Group, Id, Input, Painted, Plate};
use crate::anim::{Entrance, Spring, SPRING_C, SPRING_K, TRAY_C, TRAY_K};
use crate::theme::{Finish, Fonts, Frame, Tone, Type};
use crate::widgets::{LIST_FLOOR, PLATE_AIR, SOFT_EDGE, TRAY_LEAD};
use skia_safe::{IRect, Rect};
use std::ops::{Deref, DerefMut, Range};
use taffy::{
    AlignItems, AvailableSpace, Dimension, Display, FlexDirection, FlexWrap, LengthPercentage,
    LengthPercentageAuto, NodeId, Overflow, Position, Size, Style, TaffyTree, TraversePartialTree,
};

/// What a node is.
pub(crate) enum Kind {
    Column,
    Row,
    /// A box that scrolls its children, down or [`Attr::Sideways`]. That way it takes its size from
    /// its parent.
    Scroll(Scrolled),
    /// Stands for more items than it holds, one under the other ([`super::window`]).
    Window(Windowed),
    /// Draws itself. `None` until its painter is set.
    Paint(Option<Painted>),
    /// A paragraph. What it says is its child [`Kind::Str`].
    Text(Type, Tone),
    /// The words of the [`Kind::Text`] around it, whose style it carries for the measuring.
    Str(String, Type, Tone),
    /// Holds a place for nodes that may come. It takes no room.
    Gap,
    /// Shows another scope of the tree ([`Attr::Scope`]) in the room it has.
    Mount(Option<Mounted>),
}

impl Kind {
    fn style(&self) -> Style {
        // A box is as large as what it holds; `Attr::Grow` is what lets it give way. What is pinned in
        // it, or stands in a window, takes its place from it.
        let mut s = Style {
            position: Position::Relative,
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
            Kind::Column | Kind::Window(_) | Kind::Paint(_) | Kind::Mount(_) => {}
        }
        s
    }
}

/// Where a scroll keeps the focused node, as far as its ends let it. A scroll that names none
/// keeps it as a list does ([`crate::widgets::rest`]), and a sideways one in the middle.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) enum Follow {
    /// Where its first focus target rests, so that the others pass through that place. It glides
    /// on the cursor's spring ([`SPRING_K`]), and what it holds with it, under Reduce Motion too:
    /// a jump would throw the whole row across the screen. Where something comes or goes in it, its
    /// current target stays where it is on screen, and the others glide to their new places. A finger
    /// that lets go of it leaves it on a target, which gets focus.
    Start,
    /// In the middle, and in a list the whole row that it stands in. While focus is elsewhere a sideways
    /// scroll goes to its start. A list goes to its end where focus is under it, so that its last row
    /// is whole, and stays where it is where focus is over it.
    Centre,
    /// In the middle, and wherever focus is: the scroll goes by its current target, or by the only
    /// one it has. One with more stands at its start until it had focus.
    Current,
    /// Where it rests, while the focused node stands whole there between the scroll's paddings, and
    /// with it as much of what holds it as fits between them: a card, with the cards of its group,
    /// with their heading. Else in the middle.
    AsNeeded,
    /// In view, with this much air above and below it, design units: a scroll that runs down goes
    /// only as far as that takes, from where it is headed. Around focus it shows all of what says so
    /// ([`Attr::Whole`]), and of something longer than the view its top. It goes back to its start
    /// once focus is elsewhere.
    Shown(f32),
}

/// How far a scroll that runs down is drawn past its own ends. A page is drawn to the foot of the
/// canvas, under what a screen's owner draws over it there. While that blurs what lies under it
/// ([`crate::blur::active`]) the page is drawn to the top of the canvas too, and its ends do not fade.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) enum Page {
    /// To both ends of the canvas.
    Whole,
    /// Above its own top it fades out over this length, design units.
    Fades(f32),
}

/// How a sideways scroll of words makes room for what it holds, before it scrolls. The space between
/// what stands in it, a gap or a padding at a side, gives way evenly, until all of it fits between
/// the margins, what hangs over them too, or no more than `least` of that space is left, a share of
/// it. What still does not fit fades at the ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tight {
    pub(crate) least: f64,
    /// How far what it holds hangs over its margins ([`Attr::Edge`]), design units: the padding of
    /// the first and the last one, so that their words stand on the margin.
    pub(crate) hang: f64,
}

/// The most a node takes of the whole tree's width, whatever is around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Most {
    /// This share of it.
    Share(f32),
    /// What lies between the margins every screen shares ([`Frame::edge`]).
    Margins,
}

/// Where along one axis of the node around it a pinned node stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // A component names what it needs.
pub(crate) enum Align {
    Start,
    Middle,
    End,
    /// From one end to the other, as a panel does behind what stands on it.
    Fill,
}

impl Align {
    /// Where something `len` long starts and ends between `from` and `to`, `air` away from the end it
    /// stands at.
    fn place(self, from: f32, to: f32, len: f32, air: f32) -> (f32, f32) {
        let start = match self {
            Align::Fill => return (from + air, to - air),
            Align::Start => from + air,
            Align::Middle => from + (to - from - len) / 2.0,
            Align::End => to - len - air,
        };
        (start, start + len)
    }
}

/// A corner, an edge or the middle of the node around it, `air` design units from its sides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pin {
    pub(crate) x: Align,
    pub(crate) y: Align,
    pub(crate) air: f32,
}

/// A scroll between frames.
pub(crate) struct Scrolled {
    pub(super) scroll: Scroll,
    /// It keeps the focused node in view. A finger's drag lets go until a step moves focus. One that
    /// is centred on focus stays where the finger left it until focus has another place in it.
    pub(super) follow: bool,
    pub(super) to: Option<Follow>,
    pub(super) axis: Axis,
    /// How deep its edges fade, px.
    pub(super) soft: f32,
    /// [`Attr::Soft`]
    pub(super) deep: Option<f32>,
    /// How far under its place the end of a list is still drawn, px, once that place is another: what
    /// it shows is cut off where the end is, so that goes there and does not jump.
    pub(super) end: Spring,
    /// How far under its place a list still stands, px, once a line over it gave way or came back:
    /// its start and what it shows go there and do not jump.
    pub(super) start: Spring,
    /// The target in it that has focus, or had it last, and its place among the scroll's targets.
    pub(super) current: Option<(NodeId, usize)>,
    /// [`Attr::Tight`], and the share of its space that is left.
    pub(super) tight: Option<Tight>,
    share: f32,
    /// [`Attr::Hangs`]
    pub(super) hangs: bool,
    /// [`Attr::Still`]
    pub(super) still: bool,
    /// [`Attr::Lines`]
    pub(super) lines: Option<f32>,
    /// [`Attr::Led`]
    pub(super) led: bool,
    /// [`Attr::Page`]
    pub(super) page: Option<Page>,
    /// [`Attr::Beyond`]
    pub(super) beyond: Option<f32>,
    /// [`Attr::Under`]
    pub(super) under: Option<f32>,
    /// Where its content starts, px from its left: under the node it hangs from.
    pub(super) lead: f32,
    /// How far its content reaches from there, px.
    pub(super) reach: f32,
    /// `current` has heard that it came to rest ([`super::Event::Rest`]).
    pub(super) rested: bool,
    /// A finger let go of it since the last frame.
    pub(super) let_go: bool,
    /// What it last heard of its own place ([`super::Event::Scrolled`]), px.
    pub(super) told: Option<f32>,
}

impl Default for Scrolled {
    fn default() -> Scrolled {
        Scrolled {
            scroll: Scroll::default(),
            follow: true,
            to: None,
            axis: Axis::Vertical,
            soft: 0.0,
            deep: None,
            end: Spring::rest(0.0),
            start: Spring::rest(0.0),
            current: None,
            tight: None,
            share: 1.0,
            hangs: false,
            still: false,
            lines: None,
            led: false,
            page: None,
            beyond: None,
            under: None,
            lead: 0.0,
            reach: 0.0,
            rested: false,
            let_go: false,
            told: None,
        }
    }
}

/// A carousel ([`Follow::Start`]) before a layout: its offset, and how far from its start its
/// current target and each thing it holds stood, px.
struct Held {
    offset: f32,
    current: Option<(NodeId, f32)>,
    all: Vec<(NodeId, f32)>,
}

/// Where a node that listens for a pointer or a wheel was drawn, px on screen.
pub(super) struct Surface {
    pub(super) node: NodeId,
    pub(super) rect: Rect,
    /// The part of `rect` that shows.
    pub(super) visible: Rect,
    /// How many [`Places::placed`] were drawn before what it holds.
    pub(super) after: usize,
    /// [`super::Painter::parts`]
    pub(super) parts: Vec<Rect>,
}

impl Scrolled {
    /// Which way and how far its content is scrolled, px.
    pub(super) fn offset(&self) -> (f32, f32) {
        match self.axis {
            Axis::Vertical => (0.0, self.scroll.offset - self.start.pos as f32),
            Axis::Horizontal => (self.scroll.offset - self.lead, 0.0),
        }
    }

    /// The furthest its content scrolls in a viewport `view` long, px.
    pub(super) fn furthest(&self, view: f32) -> f32 {
        (self.lead + self.reach - view).max(0.0)
    }

    /// The part of a finger's way that this scroll takes.
    pub(super) fn along(&self, dx: f64, dy: f64) -> f32 {
        match self.axis {
            Axis::Vertical => dy as f32,
            Axis::Horizontal => dx as f32,
        }
    }
}

/// One property of a node. A length is in design units, and `None` puts back what the node
/// has when nobody sets it.
pub(crate) enum Attr {
    Width(Option<f32>),
    MaxWidth(Option<f32>),
    /// At most this share of its parent's width. In a parent that is as wide as what it holds this
    /// says nothing: [`Attr::Most`] does there.
    MaxShare(Option<f32>),
    Most(Option<Most>),
    Height(Option<f32>),
    /// At most this share of its parent's height.
    MaxHigh(Option<f32>),
    /// Where its parent has no room for all it holds, this node gives way before any other, and
    /// fades out: it is there whole or not at all. One that is told to yield no more fades back in.
    Yields(bool),
    /// As wide as its parent.
    Fill(bool),
    /// Takes the room its siblings leave, and no more.
    Grow(bool),
    /// Where its parent is too short for all it holds, this one gives way along it, down to this
    /// length. Several give way evenly. One that [`Attr::Grow`]s is at least this long, whatever it
    /// holds.
    Least(Option<f32>),
    /// Between two children.
    Gap(Option<f32>),
    /// A row goes on in a line under the first once its children are wider than it. The lines stand
    /// [`Attr::Gap`] apart.
    Wraps(bool),
    /// Between its sides and what it holds, the same at every side.
    Padding(Option<f32>),
    /// Children stand in the middle of the cross axis.
    Center(bool),
    /// Keeps the margin every screen shares at its left and right ([`Frame::edge`]), in place of its
    /// padding there.
    Edge(bool),
    /// What it holds is cut to it, with corners of this radius, design units. A dark plate cuts only the
    /// focus plate that lies on it, with its shadow.
    Cut(Option<f64>),
    /// It stands on a plate that is dark on every palette: what it holds is drawn with light ink
    /// ([`Frame::on_dark`]).
    Dark(bool),
    /// The focus plate of what it holds is drawn on it, over all that was drawn before it: for what
    /// stands over a background of its own tree. A scroll and a [`Attr::Dark`] do that unasked.
    Ground(bool),
    /// Focus can rest on it, on a plate with this corner.
    Focusable(Option<f32>),
    /// Its painter alone shows that it has focus ([`super::Look::focus`]): no plate comes to it.
    Bare(bool),
    /// How far past it the focus plate stands on every side, design units: at most
    /// [`super::PLATE_OUTSET`], and that far without this.
    Outset(Option<f32>),
    /// The focus plate lies on its own edge, with its corner: for what stands in a card or nearer to
    /// its neighbour than a plate reaches.
    Flush(bool),
    /// The focus plate is one bright line inside its edge, without glass and shadow: for a picture
    /// or a cell that fills its sheet. It goes before [`Attr::Flush`].
    Outlined(bool),
    /// Nothing shows or says that something in it has focus, as while a screen waits for an answer.
    /// What has focus still takes every input.
    HidesFocus(bool),
    /// Focus goes to it once, when it comes, as to the current choice of a list that opens. Of
    /// several that come together the first gets it. With focus outside the tree ([`Tree::leave`])
    /// none does.
    Autofocus(bool),
    /// As it comes it is the current target of its scroll ([`Tree::current`]), which stands there
    /// though focus is elsewhere.
    Current(bool),
    /// A direction it holds looks among its own focus targets first. A step into it from outside
    /// goes to the one that had focus last. It knows that one by its [`Attr::Id`], also once either has
    /// gone and come back. A sideways scroll is a [`Group::Row`] without this.
    Group(Option<Group>),
    /// A step left or right that finds nothing more in it is refused, though something else lies that
    /// way.
    Line(bool),
    /// A notch of a wheel, wherever the pointer is, scrolls the list in this node by so much, and focus
    /// stays. Without a list in it the wheel does nothing. Where no node has this, a wheel moves focus.
    Wheel(Option<f32>),
    /// A press on it acts only while it is current in its scroll ([`Tree::current`]), or has focus
    /// where nothing scrolls it. Another press only brings focus to it.
    Aims(bool),
    /// While it stands, only what it holds has focus and takes a pointer, and nothing around it hears
    /// an event. A press outside of it is a [`super::Event::Back`] for it. Once it goes, focus is back
    /// where it was. It comes last in what it lies over.
    Modal(bool),
    /// It is a text field, and open: what a person types goes to it ([`super::field`]).
    Input(Option<Input>),
    /// What a screen reader says for it.
    Label(Option<String>),
    /// What its owner finds it by ([`Tree::focus_on`]).
    Id(Option<String>),
    Painter(Option<Painted>),
    /// What it is set to, for a painter that shows a change of it: once a step on it, OK or a
    /// direction, has changed this, the former setting is in [`super::Look::swap`] until the new one
    /// has taken its place. A change that no step made shows at once, and so does every one under
    /// Reduce Motion.
    Value(Option<String>),
    Style(Type),
    Tone(Tone),
    /// Gives a value a goal. The tree moves it there from where it is.
    Send(Moves, Option<To>),
    /// Several numbers for its painter, which reads them in [`super::Look::numbers`].
    Numbers(Option<Numbers>),
    Enter(Option<Enter>),
    /// How it leaves once it is removed or not [`Attr::Shown`], where that is not back to where it
    /// came from ([`Enter`]).
    Exit(Option<Absent>),
    /// Where a layout gives it another place in what holds it, it sets out from the one it had, along
    /// its scroll on the cursor's spring. In no scroll it goes up or down with the tray that made it.
    /// Under Reduce Motion it is there at once, as every other node is.
    Glides(bool),
    /// Where a layout gives a child of it another place or another size, the child goes there from
    /// where it is drawn, on the spring of the focus plate. So does each node further in it that has
    /// an [`Attr::Id`], as the cells in the rows of a grid have. What has an id is the same thing in
    /// another node too, so it goes from the place of the one node to that of the other. All that
    /// stands in a node that gets another size goes along with that.
    ///
    /// A place is one in this node: a new node, a scroll and another size of the whole tree move
    /// nothing. What stands in a scroll in this node, or in another node with this attribute, does not
    /// go by this one, and a child that [`Attr::Glides`] goes its own way. Under Reduce Motion each
    /// child is at its new place at once.
    MovesChildren(bool),
    /// Without this it leaves, and with it it comes back. It keeps its room either way. While it
    /// leaves and once it has, neither focus nor a pointer finds it or what it holds, and nothing in
    /// it hears an event. One that is shown from its first frame on is there at once.
    Shown(bool),
    /// A gesture has it this far in, 0–1, for as long as it lasts: it neither comes nor leaves by
    /// itself. After that it goes on from there, in, or out where it is not [`Attr::Shown`] any more.
    Held(Option<f64>),
    /// It is the node with this [`Attr::Id`], lifted out of its place. As it comes it sets out from where
    /// that one stands and as large as that, as it leaves it goes back there, and until it is gone that
    /// one is not drawn. How it comes and leaves ([`Enter::From`]) says how fast. The focus plate does not
    /// follow it: it draws its own ([`super::Painter::ground`]).
    Lifts(Option<String>),
    Recoil(Option<Recoil>),
    /// What it holds goes along as one row. A value given to it or to what it holds is on its way
    /// under Reduce Motion too.
    Carousel(bool),
    /// A scroll runs to the right.
    Sideways(bool),
    Follow(Option<Follow>),
    Page(Option<Page>),
    /// A scroll that keeps focus [`Follow::Shown`] shows all of this node while focus is in it, and
    /// this much of what stands above it, design units.
    Whole(Option<f32>),
    Tight(Option<Tight>),
    /// A sideways scroll shows what it holds this far past its own sides, design units, and cuts it
    /// there, however far it is scrolled.
    Beyond(Option<f32>),
    /// A sideways scroll belongs to the current node of the one before it: it starts under that
    /// node and goes where that one goes. A wheel and a jump in it go along the row before it.
    Hangs(bool),
    /// It holds the keys of a tray, which all fit, and shows the focus plate over what lies behind it.
    /// A finger does not drag it. While focus is on a key, a press between two of them is for neither,
    /// and a wheel and a hover move nothing. Over the tray all of these are taken.
    Still(bool),
    /// It holds text to read, in lines this high, and nothing that takes focus: a step up or down
    /// scrolls three of them, and left or right as many as show but one.
    Lines(Option<f32>),
    /// A finger leads in it, and focus follows: once the finger has let go and the scroll rests with
    /// what has focus out of view, focus goes to what shows, and the scroll stays. A drag across it
    /// is for it too and moves nothing, where another list takes that for a wheel.
    Led(bool),
    /// Reaches this far past its parent's left side, for what hangs over that side to show.
    Bleed(Option<f32>),
    /// A list that runs on under the shell's trays, out to the top and the bottom of the canvas. They
    /// blur what is there, so its own edges are not soft. A tray starts at least this far before
    /// what stands over it ([`Tree::leads`]). While a modal node stands the list keeps to its place.
    Under(Option<f32>),
    /// How deep the edges of a list fade where it goes on past them, at most, and nothing blurs there.
    /// Without it they are as deep as every list's ([`SOFT_EDGE`]), and blur what they fade.
    Soft(Option<f32>),
    /// It is drawn over the shell's trays: [`Tree::draw`] leaves it out, and [`Tree::draw_over`]
    /// draws it. It stands in no scroll and in nothing that moves by itself.
    Over(bool),
    /// How many items a window stands for.
    Count(usize),
    /// How long each item of a window is.
    Extent(Option<f32>),
    /// Which item of the window around it it is. It is as long as the window's items are.
    At(Option<usize>),
    /// Stands at a corner or an edge of its parent, over what else that holds, and takes no room
    /// there. What it holds stands to the same side of it, each as wide as it is.
    Pin(Option<Pin>),
    /// Keeps a pinned node this far from the pinned ones before it. Where a node it holds would
    /// come nearer to one, all it holds starts under that one.
    Clear(Option<f32>),
    /// What a [`Kind::Mount`] shows. Without one it shows nothing.
    Scope(Option<Mounted>),
    /// It is as strong as the scopes that it belongs to stand.
    FadesAs(Option<FadesAs>),
    /// It fades as one, in a layer as large as the surface: what it holds does not show through what
    /// lies on it. Else each painter fades by itself. A picture in it that flies ([`Attr::FliesAs`]) is
    /// the ground of its page.
    FadesWhole(bool),
    /// Another painter of the node takes the place of the one before by a crossfade, where no step on the
    /// node made the change ([`Attr::Value`]). What it says to an input is new at once.
    Crossfades(bool),
    /// The key of a painter's picture. Where a page opens another one, or goes back to one, and both
    /// have a painter with the same key in view, that is one picture: it goes over from its place in the
    /// page that leaves to its place in the one that comes, and neither page draws it meanwhile. Its
    /// corner is that of its [`Attr::Cut`], else that of its focus plate ([`super::flight`]).
    FliesAs(Option<String>),
    /// The key of the picture that stands in this node's place, for what belongs to that picture: its
    /// shadow, its edge, the words on it. While the picture flies, this shows as far as it is there.
    LandsWith(Option<String>),
    /// The words of a title that fly from page to page ([`Attr::FliesAs`]) do not pass over it: where their
    /// straight way would, they fade out in the one page and in on the other.
    KeepsClear(bool),
    /// The painter has the name and the line of a title among other things, and the shade on its picture. It
    /// leaves out what of those is in the air ([`super::Look::lent`]): another node keeps the place of each
    /// ([`Attr::FliesAs`]).
    Lends(Option<Lends>),
}

pub(super) struct Node {
    pub(super) kind: Kind,
    /// What the owner calls it ([`Tree::name`]).
    pub(super) name: usize,
    pub(super) listens: Vec<&'static str>,
    pub(super) focusable: Option<f32>,
    /// [`Attr::Bare`]
    pub(super) bare: bool,
    /// [`Attr::Outset`]
    outset: Option<f32>,
    /// [`Attr::Flush`]
    flush: bool,
    /// [`Attr::Outlined`]
    outlined: bool,
    /// [`Attr::HidesFocus`]
    hides_focus: bool,
    /// [`Attr::Autofocus`], and whether it has been listed as a target.
    pub(super) autofocus: bool,
    met: bool,
    /// [`Attr::Current`]
    current: bool,
    /// [`Attr::Group`]
    pub(super) group: Option<Group>,
    /// [`Attr::Line`]
    pub(super) line: bool,
    /// [`Attr::Wheel`]
    pub(super) wheel: Option<f32>,
    /// [`Attr::Cut`]
    pub(super) cut: Option<f64>,
    /// [`Attr::Dark`]
    pub(super) dark: bool,
    /// [`Attr::Ground`]
    pub(super) ground: bool,
    /// [`Attr::Carousel`]
    pub(super) carousel: bool,
    /// [`Attr::MovesChildren`]
    pub(super) moves_children: bool,
    /// [`Attr::Over`]
    over: bool,
    /// [`Attr::FadesAs`]
    pub(super) fades_as: Option<FadesAs>,
    /// [`Attr::FadesWhole`]
    pub(super) fades_whole: bool,
    /// [`Attr::Crossfades`]
    crossfades: bool,
    /// [`Attr::FliesAs`]
    pub(super) flies_as: Option<String>,
    /// [`Attr::LandsWith`]
    pub(super) lands_with: Option<String>,
    /// [`Attr::KeepsClear`]
    pub(super) keeps_clear: bool,
    /// [`Attr::Lends`]
    pub(super) lends: Option<Lends>,
    /// [`Attr::Aims`]
    pub(super) aims: bool,
    /// [`Attr::Whole`]
    pub(super) whole: Option<f32>,
    /// [`Attr::Modal`]
    pub(super) modal: bool,
    /// [`Attr::Input`]
    pub(super) input: Option<Input>,
    pub(super) label: Option<String>,
    pub(super) id: Option<String>,
    pub(super) lengths: Lengths,
    /// What it measured at each width taffy asked about, px, since it was last [`Tree::resized`].
    asked: Vec<(Option<f32>, (f32, f32))>,
    /// As laid out, px, from the root's corner, in the content of `scroll`. Each side is on the whole
    /// pixel nearest to its place.
    pub(super) rect: Rect,
    /// How far from there the place of each side is, px.
    off: Rect,
    /// The scroll it stands in.
    pub(super) scroll: Option<NodeId>,
    /// How far it has gone to its focused look, 0–1.
    pub(super) lit: f64,
    /// Boxed: few nodes move by themselves.
    pub(super) motion: Option<Box<Motion>>,
    pub(super) moved: Moved,
    /// The tree's clock when it was first laid out, or shown again.
    pub(super) born: Option<f64>,
    /// Its owner has removed it. It takes no room, and stays until nothing in it leaves any more.
    pub(super) removed: bool,
    /// What it last heard of its size ([`super::Event::Room`]), and of how much of it shows
    /// ([`super::Event::Shows`]).
    pub(super) heard: Option<(f64, f64)>,
    pub(super) shows: Option<f64>,
}

impl Node {
    /// The focus plate of what it holds is drawn on it.
    pub(super) fn is_ground(&self) -> bool {
        self.dark || self.ground || matches!(self.kind, Kind::Scroll(_))
    }

    /// How the focus plate stands to it.
    pub(super) fn form(&self) -> Form {
        match self.outset {
            _ if self.outlined => Form::Outlined,
            _ if self.flush => Form::Flush,
            Some(by) => Form::Free(by),
            None => Form::default(),
        }
    }

    /// `rect`, which is where the node is laid out or drawn, with each side in its unrounded place.
    pub(super) fn exact(&self, rect: Rect) -> Rect {
        let off = self.off;
        Rect::from_ltrb(
            rect.left + off.left,
            rect.top + off.top,
            rect.right + off.right,
            rect.bottom + off.bottom,
        )
    }

    /// `rect`, as large as the node is drawn on its way to a new size.
    pub(super) fn drawn(&self) -> Rect {
        let (r, (wide, high)) = (self.rect, self.moved.grown);
        // The spring of a side runs past its goal, and nothing is narrower than nothing.
        let (right, bottom) = ((r.right + wide).max(r.left), (r.bottom + high).max(r.top));
        Rect::from_ltrb(r.left, r.top, right, bottom)
    }

    /// [`Motion::sides_left`]
    pub(super) fn sides_left(&self) -> [Spring; 4] {
        (self.motion.as_ref()).map_or([Spring::default(); 4], |m| m.sides_left())
    }

    /// It is drawn so much further to each side from here on ([`Motion::set_out`]).
    pub(super) fn set_sides(&mut self, by: [Spring; 4]) {
        let [left, top, right, bottom] = by.map(|by| by.pos as f32);
        let m = &mut self.moved;
        m.by = (m.by.0 + left, m.by.1 + top);
        m.grown = (m.grown.0 + right - left, m.grown.1 + bottom - top);
    }

    /// None of it is there: it has yet to come, or it has left.
    pub(super) fn hidden(&self) -> bool {
        self.motion.as_ref().is_some_and(|m| m.there() == 0.0)
    }

    /// [`Attr::Glides`]
    pub(super) fn glides(&self) -> bool {
        self.motion.as_ref().is_some_and(|m| m.glides)
    }

    /// It is on its way out or has left, and with it all it holds.
    pub(super) fn leaves(&self) -> bool {
        self.removed || self.motion.as_ref().is_some_and(|m| m.leaves)
    }

    pub(super) fn is_mount(&self, key: super::ScopeKey) -> bool {
        matches!(self.kind, Kind::Mount(Some(Mounted::Whole(k))) if k == key)
    }

    /// It has left: nothing in it is drawn or steps.
    pub(super) fn gone(&self) -> bool {
        self.motion.as_ref().is_some_and(|m| m.gone())
    }
}

/// The lengths an owner has set, design units.
#[derive(Default)]
pub(super) struct Lengths {
    pub(super) width: Option<f32>,
    max_width: Option<f32>,
    max_share: Option<f32>,
    /// [`Attr::Most`]
    most: Option<Most>,
    pub(super) height: Option<f32>,
    /// [`Attr::MaxHigh`]
    max_high: Option<f32>,
    /// [`Attr::Least`]
    least: Option<f32>,
    /// [`Attr::Yields`]
    yields: bool,
    pub(super) gap: Option<f32>,
    pub(super) padding: Option<f32>,
    bleed: Option<f32>,
    /// [`Attr::At`]
    at: Option<usize>,
    /// [`Attr::Pin`]
    pin: Option<Pin>,
    /// [`Attr::Clear`]
    clear: Option<f32>,
    /// [`Attr::Fill`]
    fill: bool,
    /// [`Attr::Edge`]
    edge: bool,
}

/// How much sooner than another node a node with [`Attr::Yields`] gives way: the others lose less
/// than a thousandth of a pixel for each one that it does.
const YIELDS: f32 = 1e6;

impl Lengths {
    /// Puts them in `style`, pixels. `edge` is the margin, `window` is how long an item of the
    /// window around it is and how far it is to the next one, `share` is what is left of the space
    /// beside things ([`Tight`]), and `across` says that the node around it is a row.
    fn apply(
        &self,
        style: &mut Style,
        k: f64,
        edge: f32,
        window: Option<(f32, f32)>,
        share: f32,
        across: bool,
    ) {
        let px = |v: f32| (f64::from(v) * k) as f32;
        let length = |v: Option<f32>| v.map_or(Dimension::auto(), |v| Dimension::length(px(v)));
        style.size.width = match self.fill {
            true if self.width.is_none() => Dimension::percent(1.0),
            _ => length(self.width),
        };
        style.size.height = length(self.height);
        let most = self.max_high.map(LengthPercentageAuto::percent);
        style.max_size.height = most.unwrap_or(LengthPercentageAuto::auto());
        style.max_size.width = match (self.max_share, self.max_width) {
            (Some(share), _) => LengthPercentageAuto::percent(share),
            (None, Some(v)) => LengthPercentageAuto::length(px(v)),
            (None, None) => LengthPercentageAuto::auto(),
        };
        if self.yields {
            style.flex_shrink = YIELDS;
        }
        let least = self.least.or(self.yields.then_some(0.0));
        let least = least.map_or(LengthPercentageAuto::auto(), |v| {
            LengthPercentageAuto::length(px(v))
        });
        match across {
            true => style.min_size.width = least,
            false => style.min_size.height = least,
        }
        let gap = self.gap.map_or(0.0, px);
        style.gap.width = LengthPercentage::length(gap * share);
        style.gap.height = LengthPercentage::length(gap);
        style.margin.left = LengthPercentageAuto::length(-self.bleed.map_or(0.0, px));
        let air = self.padding.map_or(0.0, px);
        let side = LengthPercentage::length(if self.edge { edge } else { air * share });
        let air = LengthPercentage::length(air);
        (style.padding.left, style.padding.right) = (side, side);
        (style.padding.top, style.padding.bottom) = (air, air);
        if let Some(pin) = self.pin {
            let ends = |a: Align| match a {
                Align::Fill => LengthPercentageAuto::length(px(pin.air)),
                _ => LengthPercentageAuto::auto(),
            };
            (style.inset.left, style.inset.right) = (ends(pin.x), ends(pin.x));
            (style.inset.top, style.inset.bottom) = (ends(pin.y), ends(pin.y));
        }
        if let (Some(at), Some((extent, pitch))) = (self.at, window) {
            let none = LengthPercentageAuto::length(0.0);
            style.position = Position::Absolute;
            style.size.height = Dimension::length(extent);
            (style.inset.left, style.inset.right) = (none, none);
            style.inset.top = LengthPercentageAuto::length(at as f32 * pitch);
        }
    }
}

/// What a layout was made for: the size and the shared margin in pixels, the scale, the
/// language, which picks the shapes of Han characters, and how many faces the fonts held.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Room {
    size: (f32, f32),
    k: f64,
    edge: f32,
    language: &'static str,
    faces: usize,
}

impl Room {
    pub(super) fn new(ui: &Frame, fonts: &Fonts, size: (f32, f32), k: f64) -> Room {
        Room {
            size,
            k,
            edge: ui.edge(k) as f32,
            language: pf_l10n::language(),
            faces: fonts.faces(),
        }
    }

    /// What measured one size for `other` may measure another one here.
    fn measures_as(&self, other: &Room) -> bool {
        (self.k, self.language, self.faces) == (other.k, other.language, other.faces)
    }
}

/// What a frame did, or what has been done toward the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))] // Tests read it; a frame counts either way.
pub(crate) struct Work {
    pub(crate) edits: usize,
    pub(crate) layouts: usize,
}

/// What the focus plate lay on as it was last drawn: what a plate that leaves it takes along.
#[derive(Clone, Copy, Default)]
pub(super) struct Carried {
    /// Where its content started on screen, px, and how fast that went, px a second.
    pub(super) at: (f32, f32),
    pub(super) speed: (f32, f32),
    /// How much of its opacity that had, and how much the plate on it.
    pub(super) strength: f32,
    pub(super) shown: f32,
}

/// What of a tree runs on under the shell's trays ([`Tree::runs_on`]), first at its top and then at its
/// foot.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RunsOn {
    /// How deep the parts are that stand over the tray, px.
    pub(crate) over: [f32; 2],
    /// How much there is to scroll that way, 0–1 of the run-up.
    pub(crate) past: [f32; 2],
    /// How far a tray reaches in past those parts at the most, px ([`Tree::leads`]).
    pub(crate) leads: [f32; 2],
}

/// A console's nodes: those of the shell, and those of each of its screens. They stand in one store,
/// each in a [`Scope`]. A tree starts with one, and one that is drawn alone has no other.
///
/// All a tree does it does in the scope that was entered last ([`Tree::enter`]). What crosses from
/// one to another is a [`Kind::Mount`], which has another scope drawn in its place, the focus plate
/// ([`Tree::pass_plate`]), and a picture that two of them share ([`Attr::FliesAs`]).
pub(crate) struct Tree {
    pub(super) nodes: TaffyTree<Node>,
    pub(super) now: Box<Scope>,
    /// Which one that is, and the others by their keys. Its own place is empty, and so is that of one
    /// that was dropped.
    pub(super) at: usize,
    pub(super) others: Vec<Option<Box<Scope>>>,
    /// [`Tree::take_past_end`]
    pub(super) past_end: bool,
    /// The pictures on their way from one scope to another.
    pub(super) flights: Flights,
}

impl Deref for Tree {
    type Target = Scope;

    fn deref(&self) -> &Scope {
        &self.now
    }
}

impl DerefMut for Tree {
    fn deref_mut(&mut self) -> &mut Scope {
        &mut self.now
    }
}

/// A part of a tree with a root of its own, laid out for itself, and with what a view keeps from one
/// frame to the next: its focus and the plate, how far it is scrolled, its clock. A screen that a
/// second one covers is not drawn, and has all of that when it is back.
pub(crate) struct Scope {
    pub(super) root: NodeId,
    room: Option<Room>,
    /// An edit since the last layout may have changed a size.
    dirty: bool,
    /// The nodes whose content changed since then, which may have changed their size.
    filled: Vec<NodeId>,
    /// The scrolls with an [`Attr::Tight`].
    tight: Vec<NodeId>,
    /// The nodes with an [`Attr::MovesChildren`], and where what they hold was drawn before the edits
    /// that wait for a layout ([`Tree::note_around`]).
    pub(super) movers: Vec<NodeId>,
    pub(super) stood: Vec<Noted>,
    /// The nodes a frame visits, in tree order; `None` once an edit moved one. Boxed: a screen
    /// moves by value, and its tree with it.
    pub(super) order: Option<Box<Order>>,
    pub(super) places: Places,
    /// [`Tree::painted`]
    pub(super) painted: Vec<IRect>,
    /// [`super::Field::rect`] and [`super::Field::caret`]
    pub(super) typing: Option<(Rect, Option<f32>)>,
    /// The root's corner in the last frame, px.
    pub(super) origin: (f32, f32),
    /// What the last frame drew with. `None` before the first.
    pub(super) finish: Option<Finish>,
    pub(super) focus: Option<NodeId>,
    /// Where the focused node stood when it went: the next focus is the nearest to it.
    pub(super) vacated: Option<Rect>,
    /// Where a wheel or a drag scrolled last, px, until the pointer leaves that place or does something
    /// else.
    pub(super) turned: Option<(f64, f64)>,
    /// What took the place of a focused node that is gone, in its scroll.
    pub(super) heir: Option<NodeId>,
    /// The focused node is gone from a scroll that goes only as far as focus needs
    /// ([`Follow::AsNeeded`]). It has no heir: the nearest one gets focus, once a frame has laid the
    /// scroll out without the node.
    pub(super) closes_up: bool,
    /// A target that came and asks for focus ([`Attr::Autofocus`]).
    pub(super) comes: Option<NodeId>,
    /// Where focus was as each modal node came, the last one last.
    pub(super) behind: Vec<NodeId>,
    pub(super) plate: Plate,
    /// How far down the list under the plate stood in the last layout from where it is now laid out,
    /// where it glides from there ([`Self::set_out`]), px.
    pub(super) plate_off: f32,
    pub(super) carried: Carried,
    /// The console's focus is in another scope: this one keeps its own, and shows no plate.
    pub(super) rests: bool,
    /// [`Tree::be_sheet`]
    pub(super) sheet: bool,
    /// What the walk that draws it goes by ([`super::paint`]).
    pub(super) seen: Seen,
    /// What of the canvas the last frame could draw on, px, from the root's corner.
    pub(super) canvas: Option<Rect>,
    /// The removed nodes that still leave ([`Node::removed`]).
    pub(super) leaving: Vec<NodeId>,
    /// The nodes that listen for a pointer, in paint order, as last drawn.
    pub(super) surfaces: Vec<Surface>,
    /// The one that has the pointer, from a press it took to the release.
    pub(super) pressed: Option<NodeId>,
    /// The scroll a finger is dragging, or the node that slides.
    pub(super) dragging: Option<NodeId>,
    /// An input since the last frame moved a scroll, or lets one follow focus again.
    pub(super) steered: bool,
    /// The recoil of a refused move, design units, and the container it runs in ([`Recoil`]).
    pub(super) bump: Spring,
    pub(super) recoiling: Option<NodeId>,
    pub(super) bump_axis: Axis,
    /// How much time its frames have been given, seconds, and how much of it by the last one that
    /// stepped what moves ([`Tree::advance`]).
    pub(super) age: f64,
    pub(super) drawn_at: f64,
    /// The time a painter reads, where that is not [`Self::age`] ([`Tree::clock`]).
    pub(super) time: Option<f64>,
    /// This frame's Reduce Motion, and what it says of the shell's trays ([`Frame::trays`]).
    pub(super) reduced: bool,
    pub(super) trays: [f64; 2],
    /// The nodes lifted out of their places in this frame, each with the one that is drawn for it
    /// ([`Attr::Lifts`]).
    pub(super) lifted: Vec<(NodeId, NodeId)>,
    /// The last frame drew a painter that reads the clock where a person sees it.
    pub(super) clock_shows: bool,
    /// What arrives ([`Enter`]), until the last of it has: the rows, cards and parts, and the covers. Each
    /// has the entrances of rows, cards, cells and parts.
    pub(super) entrance: [Option<[Entrance; 4]>; 2],
    /// The first of each of the two have started to arrive.
    pub(super) came: [bool; 2],
    /// How bright a press still has the focused node ([`super::Look::pressed`]).
    pub(super) flash: f64,
    /// Nothing has been drawn yet: the first frame lands every motion at once.
    pub(super) fresh: bool,
    /// [`Tree::land_in_place`]
    pub(super) in_place: bool,
    pub(super) work: Work,
    /// The last frame's.
    pub(super) done: Work,
}

/// What a scope has worked out for the walk that draws it.
#[derive(Clone, Copy, Default)]
pub(super) struct Seen {
    /// The focused node, and its place among the targets.
    pub(super) focus: Option<(NodeId, usize)>,
    /// The scroll in whose content a plate without a target fades out, or the root.
    pub(super) lost: Option<Id>,
    /// How much of the room a modal node has ([`Tree::covered`]), and that one is up.
    pub(super) covered: f32,
    pub(super) modal: bool,
}

#[derive(Default)]
pub(super) struct Order {
    pub(super) targets: Vec<NodeId>,
    /// The modal node on top, and which of the targets are in it.
    pub(super) modal: Option<(NodeId, Range<usize>)>,
    /// Each modal node as they are drawn, also one on its way out.
    pub(super) modals: Vec<NodeId>,
    pub(super) scrolls: Vec<NodeId>,
    /// The scrolls in what leaves. They go on to where they were going and follow nothing.
    pub(super) coasting: Vec<NodeId>,
    pub(super) windows: Vec<NodeId>,
    /// Those that listen for their size, or for how much of them shows.
    pub(super) rooms: Vec<NodeId>,
    /// Those that move by themselves.
    pub(super) moving: Vec<NodeId>,
    /// Those with [`Attr::Over`], each with which of the targets are in it.
    pub(super) over: Vec<(NodeId, Range<usize>)>,
    pub(super) mounts: Vec<NodeId>,
    /// The platform's keyboard types into the open field ([`Input::system`]).
    pub(super) typed: bool,
}

/// What a node goes by among the places.
pub(super) fn id(node: NodeId) -> Id {
    Id(node.into())
}

impl Default for Tree {
    fn default() -> Tree {
        let mut nodes = TaffyTree::new();
        // The tree rounds each side of a node on its own ([`Tree::settle`]).
        nodes.disable_rounding();
        Tree {
            now: Box::new(Scope::new(leaf(&mut nodes, Kind::Column))),
            nodes,
            at: 0,
            others: vec![None],
            past_end: false,
            flights: Flights::default(),
        }
    }
}

impl Scope {
    pub(super) fn new(root: NodeId) -> Scope {
        Scope {
            root,
            room: None,
            dirty: true,
            filled: Vec::new(),
            tight: Vec::new(),
            movers: Vec::new(),
            stood: Vec::new(),
            order: None,
            places: Places::default(),
            painted: Vec::new(),
            typing: None,
            origin: (0.0, 0.0),
            finish: None,
            focus: None,
            vacated: None,
            turned: None,
            heir: None,
            closes_up: false,
            comes: None,
            behind: Vec::new(),
            plate: Plate::default(),
            carried: Carried::default(),
            rests: false,
            sheet: false,
            seen: Seen::default(),
            canvas: None,
            plate_off: 0.0,
            leaving: Vec::new(),
            surfaces: Vec::new(),
            pressed: None,
            dragging: None,
            steered: false,
            bump: Spring::rest(0.0),
            recoiling: None,
            bump_axis: Axis::Vertical,
            age: 0.0,
            drawn_at: -1.0,
            time: None,
            reduced: false,
            trays: [0.0; 2],
            lifted: Vec::new(),
            clock_shows: false,
            entrance: [None; 2],
            came: [false; 2],
            flash: 0.0,
            fresh: true,
            in_place: false,
            work: Work::default(),
            done: Work::default(),
        }
    }
}

pub(super) fn leaf(nodes: &mut TaffyTree<Node>, kind: Kind) -> NodeId {
    let style = kind.style();
    let node = Node {
        kind,
        name: 0,
        listens: Vec::new(),
        focusable: None,
        bare: false,
        outset: None,
        flush: false,
        outlined: false,
        hides_focus: false,
        autofocus: false,
        met: false,
        current: false,
        group: None,
        line: false,
        wheel: None,
        cut: None,
        dark: false,
        ground: false,
        carousel: false,
        moves_children: false,
        over: false,
        fades_as: None,
        fades_whole: false,
        crossfades: false,
        flies_as: None,
        lands_with: None,
        keeps_clear: false,
        lends: None,
        aims: false,
        whole: None,
        modal: false,
        input: None,
        label: None,
        id: None,
        lengths: Lengths::default(),
        asked: Vec::new(),
        rect: Rect::new_empty(),
        off: Rect::new_empty(),
        scroll: None,
        lit: 0.0,
        motion: None,
        moved: Moved::STILL,
        born: None,
        removed: false,
        heard: None,
        shows: None,
    };
    nodes
        .new_leaf_with_context(style, node)
        .expect("make a node")
}

impl Tree {
    /// The next frame is drawn at `t` seconds of its owner's clock. Trees that share a clock show
    /// one time, so a spinner goes on where the one before it stood. A tree that is told none
    /// counts from its own first frame.
    pub(crate) fn clock(&mut self, t: f64) {
        self.time = Some(t);
    }

    /// The tree comes over another one that stays: its first plate is on its focus from the first frame
    /// on, and does not wait for one that leaves the other tree, to go on from there. Under Reduce
    /// Motion all that is in its first frame stands there at once.
    pub(crate) fn land_in_place(&mut self) {
        self.in_place = true;
        self.plate.set_in_place(true);
    }

    /// The node everything stands in: a column as large as the frame.
    pub(crate) fn root(&self) -> NodeId {
        self.root
    }

    /// A loose node, for [`Self::append`] or an insert to place.
    pub(crate) fn create(&mut self, kind: Kind) -> NodeId {
        self.work.edits += 1;
        leaf(&mut self.nodes, kind)
    }

    /// How many edits there have been since the last frame.
    pub(crate) fn edits(&self) -> usize {
        self.work.edits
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
            self.note_around(node);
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

    /// Removes `node` and all it holds. What in it has a way out ([`Attr::Exit`]) and is in view
    /// leaves first, in the place where it was, and the rest of the tree closes up at once. A focus plate
    /// in it goes with it where neither is in view, as on a tray that has not risen yet.
    pub(crate) fn remove(&mut self, node: NodeId) {
        self.note_around(node);
        self.work.edits += 1;
        self.touched();
        let plate = (self.under_plate()).filter(|on| self.up(*on).any(|n| n == node));
        if plate.is_some_and(|on| !self.in_view(on)) {
            self.plate.hide();
        }
        if self.up(node).any(|n| self.node(n).gone()) || !self.see_out(node) {
            return self.forget(node);
        }
        self.stand_down(node);
        self.node_mut(node).removed = true;
        self.restyle(node, |s| s.display = Display::None);
        self.leaving.push(node);
    }

    /// Has what can leave `node` do so, and takes away the rest. `false` when nothing in it leaves.
    fn see_out(&mut self, node: NodeId) -> bool {
        let n = self.node(node);
        if n.born.is_none() || n.gone() {
            return false;
        }
        let exits = n.motion.as_ref().is_some_and(|m| m.has_exit());
        if n.leaves() || (exits && self.in_view(node)) {
            let age = self.age;
            if let Some(motion) = &mut self.node_mut(node).motion {
                motion.turn(true, age);
            }
            return true;
        }
        let mut any = false;
        for i in (0..self.nodes.child_count(node)).rev() {
            let child = self.child(node, i);
            match self.see_out(child) {
                true => any = true,
                false => self.forget(child),
            }
        }
        any
    }

    /// Whether any of `node` lies in what the tree fills, as last drawn.
    fn in_view(&self, node: NodeId) -> bool {
        let (width, height) = self.room_size().unwrap_or_default();
        let all = Rect::from_wh(width, height).with_offset(self.origin);
        self.on_screen(node).intersects(all)
    }

    /// `node` leaves: focus and a pointer can go to nothing in it any more. A target that comes back
    /// asks for focus anew.
    fn stand_down(&mut self, node: NodeId) {
        for i in 0..self.nodes.child_count(node) {
            self.stand_down(self.child(node, i));
        }
        self.unplace(node);
        self.surfaces.retain(|s| s.node != node);
        self.node_mut(node).met = false;
    }

    /// What `node` holds is there again, after it had left: anew, and with nothing on its way.
    fn stand_up(&mut self, node: NodeId) {
        for i in 0..self.nodes.child_count(node) {
            self.stand_up(self.child(node, i));
        }
        let age = self.age;
        let n = self.node_mut(node);
        n.born = n.born.map(|_| age);
        if let Some(motion) = &mut n.motion {
            motion.land();
        }
    }

    /// [`Attr::Shown`]. The root is a whole screen: it keeps its focus for when it comes back. A part
    /// without an [`Enter`] that comes back together with what holds it comes with that, and not a
    /// second time in it.
    fn show(&mut self, node: NodeId, on: bool) {
        let (age, n) = (self.age, self.node(node));
        let (new, gone) = (n.born.is_none(), n.gone());
        let away = |n| (self.node(n).motion.as_ref()).is_some_and(|m| m.there() == 0.0);
        let along = gone && self.up(node).skip(1).any(away);
        let motion = self.motion(node);
        motion.turn(!on, age);
        if new && !on {
            motion.vanish();
        }
        if along && on && motion.enter.is_none() {
            motion.appear();
        }
        if on && gone {
            self.stand_up(node);
        } else if !on && node != self.root {
            self.stand_down(node);
        }
        self.order = None;
    }

    /// Takes away the removed nodes in which nothing leaves any more, and lists the others.
    pub(super) fn clear_away(&mut self) {
        for node in self.leaving.clone() {
            let lives = self.nodes.get_node_context(node).is_some();
            if lives && !self.leaves_yet(node) {
                self.forget(node);
            }
        }
        self.order = None;
        self.listed();
    }

    /// Whether anything in `node`, or `node` itself, is on its way out where a person can see it.
    fn leaves_yet(&self, node: NodeId) -> bool {
        let way = |n: &Node| n.motion.as_ref().is_some_and(|m| m.leaves && !m.gone());
        fn any(tree: &Tree, at: NodeId, way: &dyn Fn(&Node) -> bool) -> bool {
            let mut held = (0..tree.nodes.child_count(at)).map(|i| tree.child(at, i));
            way(tree.node(at)) || held.any(|n| any(tree, n, way))
        }
        !self.up(node).any(|n| self.node(n).gone()) && any(self, node, &way)
    }

    pub(super) fn forget(&mut self, node: NodeId) {
        for i in (0..self.nodes.child_count(node)).rev() {
            self.forget(self.child(node, i));
        }
        self.unplace(node);
        self.surfaces.retain(|s| s.node != node);
        self.leaving.retain(|n| *n != node);
        self.behind.retain(|n| *n != node);
        self.tight.retain(|n| *n != node);
        self.movers.retain(|n| *n != node);
        self.keep_motion(node);
        self.nodes.remove(node).expect("remove a node");
    }

    /// Focus can go to where the last frame drew `node` no more, and not wait for the next one. The
    /// place that it leaves is the one it was laid out in, which the next one of a list takes.
    fn unplace(&mut self, node: NodeId) {
        let placed = &mut self.places.placed;
        if let Some(i) = placed.iter().position(|p| p.id == id(node)) {
            let was = placed.remove(i).rect;
            if self.focus == Some(node) {
                self.vacated = Some(laid_out(&self.nodes, node, was));
            }
            for s in &mut self.surfaces {
                s.after -= usize::from(s.after > i);
            }
        }
    }

    pub(crate) fn set(&mut self, node: NodeId, attr: Attr) {
        self.work.edits += 1;
        match attr {
            Attr::Width(v) => self.measured(node, |l| l.width = v),
            Attr::MaxWidth(v) => self.measured(node, |l| l.max_width = v),
            Attr::MaxShare(v) => self.measured(node, |l| l.max_share = v),
            Attr::Most(v) => self.measured(node, |l| l.most = v),
            Attr::Height(v) => self.measured(node, |l| l.height = v),
            Attr::MaxHigh(v) => self.measured(node, |l| l.max_high = v),
            Attr::Yields(on) => {
                let stays = self.node(node).lengths.yields && !on;
                let motion = self.motion(node);
                if stays {
                    motion.send(Moves::Opacity, Some(To(1.0, (TRAY_K, TRAY_C))));
                }
                self.measured(node, |l| l.yields = on);
            }
            Attr::Fill(on) => self.measured(node, |l| l.fill = on),
            Attr::Gap(v) => self.measured(node, |l| l.gap = v),
            Attr::Wraps(on) => self.restyle(node, |s| {
                s.flex_wrap = match on {
                    true => FlexWrap::Wrap,
                    false => FlexWrap::NoWrap,
                }
            }),
            Attr::Padding(v) => self.measured(node, |l| l.padding = v),
            Attr::Edge(on) => self.measured(node, |l| l.edge = on),
            Attr::Bleed(v) => self.measured(node, |l| l.bleed = v),
            Attr::At(v) => self.measured(node, |l| l.at = v),
            Attr::Pin(pin) => {
                self.measured(node, |l| l.pin = pin);
                self.restyle(node, |s| {
                    (s.position, s.align_items) = match pin.map(|p| p.x) {
                        None => (Position::Relative, AlignItems::NORMAL),
                        Some(Align::Fill) => (Position::Absolute, AlignItems::NORMAL),
                        Some(Align::Start) => (Position::Absolute, AlignItems::START),
                        Some(Align::Middle) => (Position::Absolute, AlignItems::CENTER),
                        Some(Align::End) => (Position::Absolute, AlignItems::END),
                    }
                });
            }
            Attr::Clear(v) => self.measured(node, |l| l.clear = v),
            Attr::Count(n) => self.windowed(node, |w| w.count = n),
            Attr::Extent(v) => self.windowed(node, |w| w.extent = v.unwrap_or(0.0)),
            Attr::Hangs(on) => self.scrolling(node, |s| s.hangs = on),
            Attr::Still(on) => self.scrolling(node, |s| s.still = on),
            Attr::Lines(v) => self.scrolling(node, |s| s.lines = v),
            Attr::Led(on) => self.scrolling(node, |s| s.led = on),
            Attr::Page(page) => self.scrolling(node, |s| s.page = page),
            Attr::Beyond(more) => self.scrolling(node, |s| s.beyond = more),
            Attr::Whole(more) => self.node_mut(node).whole = more,
            Attr::Under(v) => self.scrolling(node, |s| s.under = v),
            Attr::Soft(v) => {
                self.scrolling(node, |s| s.deep = v);
                self.dirty = true;
            }
            Attr::Tight(tight) => {
                self.scrolling(node, |s| s.tight = tight);
                self.tight.retain(|n| *n != node);
                self.tight.extend(tight.map(|_| node));
                self.dirty = true;
            }
            Attr::Grow(on) => self.restyle(node, |s| {
                (s.flex_grow, s.flex_shrink, s.flex_basis) = match on {
                    true => (1.0, 1.0, Dimension::length(0.0)),
                    false => (0.0, 0.0, Dimension::auto()),
                }
            }),
            Attr::Least(v) => {
                self.measured(node, |l| l.least = v);
                self.restyle(node, |s| s.flex_shrink = f32::from(u8::from(v.is_some())));
            }
            Attr::Center(on) => {
                self.restyle(node, |s| {
                    s.align_items = match on {
                        true => AlignItems::CENTER,
                        false => AlignItems::NORMAL,
                    }
                });
            }
            Attr::Focusable(corner) => {
                self.node_mut(node).focusable = corner;
                if corner.is_none() {
                    self.unplace(node);
                }
                self.order = None;
            }
            Attr::Bare(on) => self.node_mut(node).bare = on,
            Attr::Outset(by) => self.node_mut(node).outset = by,
            Attr::Flush(on) => self.node_mut(node).flush = on,
            Attr::Outlined(on) => self.node_mut(node).outlined = on,
            Attr::HidesFocus(on) => self.node_mut(node).hides_focus = on,
            Attr::Autofocus(on) => self.node_mut(node).autofocus = on,
            Attr::Current(on) => self.node_mut(node).current = on,
            Attr::Group(group) => self.node_mut(node).group = group,
            Attr::Line(on) => self.node_mut(node).line = on,
            Attr::Wheel(notch) => self.node_mut(node).wheel = notch,
            Attr::Cut(corner) => self.node_mut(node).cut = corner,
            Attr::Dark(on) => self.node_mut(node).dark = on,
            Attr::Ground(on) => self.node_mut(node).ground = on,
            Attr::Carousel(on) => self.node_mut(node).carousel = on,
            Attr::Over(on) => {
                self.node_mut(node).over = on;
                self.order = None;
            }
            Attr::Aims(on) => self.node_mut(node).aims = on,
            Attr::Modal(on) => {
                self.node_mut(node).modal = on;
                self.order = None;
            }
            Attr::Input(input) => {
                let system = |i: &Option<Input>| i.as_ref().is_some_and(|i| i.system);
                let was = std::mem::replace(&mut self.node_mut(node).input, input);
                if system(&was) != system(&self.node(node).input) {
                    self.order = None;
                }
            }
            Attr::Label(label) => self.node_mut(node).label = label,
            Attr::Id(id) => {
                // Another thing stands there now, and the next layout has it set out for the place.
                if self.node(node).id != id {
                    self.dirty |= self.note_around(node);
                }
                self.node_mut(node).id = id;
            }
            Attr::Painter(painter) => {
                let was = std::mem::replace(&mut self.node_mut(node).kind, Kind::Paint(painter));
                let n = self.node(node);
                let drawn = n.crossfades && n.born.is_some() && !n.gone();
                if let Kind::Paint(Some(was)) = was {
                    if drawn {
                        let rect = n.rect;
                        self.motion(node)
                            .make_way(was, (rect.width(), rect.height()));
                    }
                }
                if !self.sized(node) {
                    self.filled.push(node);
                }
            }
            Attr::Value(None) if self.node(node).motion.is_none() => {}
            Attr::Value(value) => {
                let reduced = self.reduced;
                self.motion(node).value(value, reduced);
            }
            Attr::Send(moves, to) => self.motion(node).send(moves, to),
            Attr::Numbers(to) => self.motion(node).count(to),
            Attr::Enter(enter) => self.motion(node).enter = enter,
            Attr::Exit(exit) => self.motion(node).exit = exit,
            Attr::Glides(on) => self.motion(node).glides = on,
            Attr::MovesChildren(on) => {
                self.node_mut(node).moves_children = on;
                self.movers.retain(|n| *n != node);
                self.movers.extend(on.then_some(node));
            }
            Attr::Shown(on) => self.show(node, on),
            Attr::Held(far) => self.motion(node).held = far,
            Attr::Lifts(id) => self.motion(node).lifts = id,
            Attr::Recoil(recoil) => self.motion(node).recoil = recoil,
            Attr::Sideways(on) => {
                let axis = if on { Axis::Horizontal } else { Axis::Vertical };
                self.scrolling(node, |s| s.axis = axis);
                self.restyle(node, |s| {
                    (s.flex_direction, s.overflow.x, s.overflow.y) = match on {
                        true => (FlexDirection::Row, Overflow::Scroll, Overflow::Visible),
                        false => (FlexDirection::Column, Overflow::Visible, Overflow::Scroll),
                    }
                });
            }
            Attr::Follow(to) => self.scrolling(node, |s| {
                s.to = to;
                s.scroll.glide = (to == Some(Follow::Start)).then_some((SPRING_K, SPRING_C));
            }),
            Attr::Scope(of) => {
                self.node_mut(node).kind = Kind::Mount(of);
                self.order = None;
            }
            Attr::FadesAs(of) => self.node_mut(node).fades_as = of,
            Attr::FadesWhole(on) => self.node_mut(node).fades_whole = on,
            Attr::Crossfades(on) => self.node_mut(node).crossfades = on,
            Attr::FliesAs(key) => self.node_mut(node).flies_as = key,
            Attr::LandsWith(key) => self.node_mut(node).lands_with = key,
            Attr::KeepsClear(on) => self.node_mut(node).keeps_clear = on,
            Attr::Lends(keys) => self.node_mut(node).lends = keys,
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
            self.filled.push(node);
        }
    }

    pub(crate) fn set_text(&mut self, node: NodeId, words: &str) {
        self.work.edits += 1;
        if let Kind::Str(old, ..) = &mut self.node_mut(node).kind {
            words.clone_into(old);
            self.filled.push(node);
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

    /// The first node that `fits`, `at` itself or in it, in tree order. Nothing in it that leaves.
    pub(super) fn find(&self, at: NodeId, fits: &dyn Fn(&Node) -> bool) -> Option<NodeId> {
        if fits(self.node(at)) {
            return Some(at);
        }
        let mut stays = (0..self.nodes.child_count(at))
            .map(|i| self.child(at, i))
            .filter(|n| !self.node(*n).leaves());
        stays.find_map(|n| self.find(n, fits))
    }

    /// `node` and each one around it, up to the root.
    pub(super) fn up(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(node), |n| self.nodes.parent(*n))
    }

    /// Whether `node` or one around it leaves.
    pub(super) fn leaves(&self, node: NodeId) -> bool {
        self.up(node).any(|n| self.node(n).leaves())
    }

    /// The tree leaves as a whole: it takes no input, and nothing in it hears an event.
    pub(crate) fn deaf(&self) -> bool {
        self.node(self.root).leaves()
    }

    /// The tree has left as a whole.
    pub(crate) fn gone(&self) -> bool {
        self.node(self.root).gone()
    }

    /// The node called `id` is not [`Attr::Shown`], and none of it is drawn any more. Until then its
    /// owner keeps what stands beside it in place.
    pub(crate) fn has_left(&self, id: &str) -> bool {
        let mut nodes = vec![self.root];
        while let Some(at) = nodes.pop() {
            let n = self.node(at);
            if n.id.as_deref() == Some(id) && !n.removed {
                return n.gone();
            }
            nodes.extend((0..self.nodes.child_count(at)).map(|i| self.child(at, i)));
        }
        false
    }

    /// From the corner of the node called `id` to the tree's far corner, as last drawn: where an
    /// owner draws what is no node of the tree.
    pub(crate) fn room_from(&self, id: &str) -> Option<Rect> {
        let called = |n: &Node| n.id.as_deref() == Some(id);
        let at = self.on_screen(self.find(self.root, &called)?);
        let (width, height) = self.room?.size;
        let (right, bottom) = (self.origin.0 + width, self.origin.1 + height);
        Some(Rect::from_ltrb(at.left, at.top, right, bottom))
    }

    /// The scale of the last layout.
    pub(super) fn scale(&self) -> f64 {
        self.room.map_or(1.0, |r| r.k)
    }

    /// The size of the last layout, px, wherever the tree is on its way to.
    pub(crate) fn room_size(&self) -> Option<(f32, f32)> {
        self.room.map(|r| r.size)
    }

    pub(super) fn node(&self, node: NodeId) -> &Node {
        self.nodes.get_node_context(node).expect("a live node")
    }

    pub(super) fn node_mut(&mut self, node: NodeId) -> &mut Node {
        self.nodes.get_node_context_mut(node).expect("a live node")
    }

    /// What `node` does by itself, for an edit. From here on every frame steps it.
    pub(super) fn motion(&mut self, node: NodeId) -> &mut Motion {
        if self.node(node).motion.is_none() {
            self.order = None;
        }
        self.node_mut(node).motion.get_or_insert_default()
    }

    fn scrolling(&mut self, node: NodeId, change: impl FnOnce(&mut Scrolled)) {
        if let Some(s) = self.scrolled(node) {
            change(s);
        }
    }

    fn windowed(&mut self, node: NodeId, change: impl FnOnce(&mut Windowed)) {
        if let Kind::Window(w) = &mut self.node_mut(node).kind {
            change(w);
            self.dirty = true;
        }
    }

    /// Changes a length. The next layout gives it to taffy.
    fn measured(&mut self, node: NodeId, change: impl FnOnce(&mut Lengths)) {
        change(&mut self.node_mut(node).lengths);
        self.dirty = true;
    }

    fn restyle(&mut self, node: NodeId, change: impl FnOnce(&mut Style)) {
        let mut style = self.nodes.style(node).expect("a live node").clone();
        change(&mut style);
        self.nodes.set_style(node, style).expect("a live node");
        self.dirty = true;
    }

    /// Whether `node` keeps its size whatever it holds. One that grows does not: what it holds is
    /// the least it can be.
    fn sized(&self, node: NodeId) -> bool {
        let l = &self.node(node).lengths;
        let grows = self.nodes.style(node).expect("a live node").flex_grow > 0.0;
        l.width.is_some() && l.height.is_some() && !grows
    }

    /// Whether `node` measures as it did each time the layout asked. If it does, nothing moves.
    fn measures_alike(&self, node: NodeId, ui: &Frame, fonts: &Fonts, k: f64) -> bool {
        let n = self.node(node);
        let alike =
            |(width, was): &(Option<f32>, _)| measure(&n.kind, ui, fonts, k, *width) == *was;
        n.asked.len() <= ASKED && n.asked.iter().all(alike)
    }

    /// `node` measures another size than it did.
    fn resized(&mut self, node: NodeId) {
        self.node_mut(node).asked.clear();
        self.nodes.mark_dirty(node).expect("a live node");
        self.dirty = true;
    }

    /// A node came, went or moved.
    fn touched(&mut self) {
        self.dirty = true;
        self.order = None;
    }

    /// Whether an edit or another `room` than the last asks for a layout.
    pub(super) fn due(&self, room: &Room) -> bool {
        self.dirty || self.room.as_ref() != Some(room)
    }

    /// Lays the nodes out to fill `size` pixels, when one is [`Self::due`] or changed its size.
    pub(super) fn layout(&mut self, ui: &Frame, fonts: &Fonts, size: (f32, f32), k: f64) {
        let room = Room::new(ui, fonts, size, k);
        let anew = !(self.room).is_some_and(|was| room.measures_as(&was));
        for node in std::mem::take(&mut self.filled) {
            let lives = self.nodes.get_node_context(node).is_some();
            if lives && !anew && !self.measures_alike(node, ui, fonts, k) {
                self.resized(node);
            }
        }
        if !self.due(&room) {
            return;
        }
        let glides = self.room == Some(room);
        if !glides {
            // What was removed stands where the last room had it, and nothing lays it out again.
            for node in std::mem::take(&mut self.leaving) {
                if self.nodes.get_node_context(node).is_some() {
                    self.forget(node);
                }
            }
            self.order = None;
        }
        self.note_all(glides);
        let tight = self.tight();
        tight.iter().for_each(|(n, _)| self.share(*n, 1.0));
        self.arrange(ui, fonts, &room, anew);
        self.tighten(ui, fonts, &room, tight);
        self.settle(self.root, Rect::from_size(size), None, k, glides);
        self.turn_back();
        self.set_children_out();
        self.room = Some(room);
        self.dirty = false;
        self.work.layouts += 1;
    }

    /// The scrolls that make room for what they hold, and how each does.
    fn tight(&self) -> Vec<(NodeId, Tight)> {
        let how = |n: &NodeId| match &self.node(*n).kind {
            Kind::Scroll(s) => s.tight.map(|t| (*n, t)),
            _ => None,
        };
        self.tight.iter().filter_map(how).collect()
    }

    fn share(&mut self, scroll: NodeId, share: f32) {
        self.scrolling(scroll, |s| s.share = share);
    }

    /// Takes from each of the scrolls `tight` that is wider than its margins leave as much of its
    /// space as that needs. How wide it is goes evenly with its space, so two layouts say how much
    /// that is.
    fn tighten(&mut self, ui: &Frame, fonts: &Fonts, room: &Room, tight: Vec<(NodeId, Tight)>) {
        // With `share` of its space left. What hangs over the margins is over them.
        let over = |tree: &Tree, n: NodeId, how: Tight, share: f64| {
            let l = tree.nodes.layout(n).expect("a laid-out node");
            let hangs = 2.0 * how.hang * room.k * share;
            l.scrollable_overflow_rect.right() - l.size.width + hangs as f32
        };
        let wide = tight
            .into_iter()
            .map(|(n, how)| (n, how, over(self, n, how, 1.0)));
        let wide: Vec<_> = wide.filter(|(.., over)| *over > 0.0).collect();
        if wide.is_empty() {
            return;
        }
        wide.iter()
            .for_each(|(n, how, _)| self.share(*n, how.least as f32));
        self.arrange(ui, fonts, room, false);
        for (n, how, all) in wide {
            let left = -over(self, n, how, how.least).min(0.0);
            let least = how.least as f32;
            self.share(n, least + (1.0 - least) * left / (all + left));
        }
        self.arrange(ui, fonts, room, false);
    }

    /// Has taffy lay the nodes out in `room`, each measured again when `anew`.
    fn arrange(&mut self, ui: &Frame, fonts: &Fonts, room: &Room, anew: bool) {
        self.fit(self.root, room, anew, None, 1.0);
        let ((width, height), k) = (room.size, room.k);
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
                        let (w, h) = node.map_or((0.0, 0.0), |n| {
                            let size = measure(&n.kind, ui, fonts, k, width);
                            n.asked.retain(|(asked, _)| *asked != width);
                            if n.asked.len() <= ASKED {
                                n.asked.push((width, size));
                            }
                            size
                        });
                        // Not made whole here: along a list that would add up.
                        Size {
                            width: known.width.unwrap_or(w),
                            height: known.height.unwrap_or(h),
                        }
                    },
                )
            })
            .expect("lay the tree out");
    }

    /// Gives `node` and all it holds their lengths in pixels, and has every one of them measured
    /// again when `all`. `window` is the item length and the pitch of the window it stands in, and
    /// `share` is what is left of the space in the scroll around it ([`Tight`]).
    fn fit(
        &mut self,
        node: NodeId,
        room: &Room,
        all: bool,
        window: Option<(f32, f32)>,
        share: f32,
    ) {
        let (hang, share) = match &self.node(node).kind {
            Kind::Scroll(s) => s.tight.map_or((0.0, share), |t| (t.hang * room.k, s.share)),
            _ => (0.0, share),
        };
        let (own, length) = match self.items(node, room.k) {
            Some((extent, pitch, length)) => (Some((extent, pitch)), Some(length)),
            None => (None, None),
        };
        for i in 0..self.nodes.child_count(node) {
            self.fit(self.child(node, i), room, all, own, share);
        }
        let was = self.nodes.style(node).expect("a live node");
        let mut style = was.clone();
        let edge = room.edge - hang as f32 * share;
        let around = self.nodes.parent(node).map(|n| self.nodes.style(n));
        let across =
            around.is_some_and(|s| s.expect("a live node").flex_direction == FlexDirection::Row);
        let lengths = &self.node(node).lengths;
        lengths.apply(&mut style, room.k, edge, window, share, across);
        if let Some(most) = lengths.most {
            style.max_size.width = LengthPercentageAuto::length(match most {
                Most::Share(share) => room.size.0 * share,
                Most::Margins => room.size.0 - 2.0 * room.edge,
            });
        }
        if let Some(length) = length {
            style.size.height = Dimension::length(length);
        }
        if style != *was {
            self.nodes.set_style(node, style).expect("a live node");
        }
        if all {
            self.resized(node);
        }
    }

    /// How long an item of the window `node` is, how far it is to the next one, and how long they
    /// are together, px. `None` for any other node.
    fn items(&mut self, node: NodeId, k: f64) -> Option<(f32, f32, f32)> {
        let px = |v: f32| (f64::from(v) * k) as f32;
        let n = self.node_mut(node);
        let gap = px(n.lengths.gap.unwrap_or(0.0));
        let Kind::Window(w) = &mut n.kind else {
            return None;
        };
        let extent = px(w.extent);
        w.pitch = extent + gap;
        Some((extent, w.pitch, (w.count as f32 * w.pitch - gap).max(0.0)))
    }

    /// Reads `node` and all it holds back from taffy, its parent standing at `at`, unrounded: each
    /// side is rounded once, from its own place, so that nothing adds up. `glides`: what a carousel
    /// holds goes to a new place from where it was, and not at once. A removed node goes where the one
    /// it stood in goes.
    fn settle(&mut self, node: NodeId, at: Rect, scroll: Option<NodeId>, k: f64, glides: bool) {
        let held = self.held(node).filter(|_| glides);
        let l = *self.nodes.layout(node).expect("a laid-out node");
        // A scroll's viewport holds the plate's air at its left. Places are summed from the
        // viewport's corner: summed from the row's own, the last bit of the float differs.
        let air = match scroll.is_some() && self.nodes.parent(node) == scroll {
            true => (PLATE_AIR * k) as f32,
            false => 0.0,
        };
        let (w, h) = (l.size.width, l.size.height);
        let mut rect = Rect::from_xywh(
            (at.left - air) + (air + l.location.x),
            at.top + l.location.y,
            w,
            h,
        );
        if let Some(pin) = self.node(node).lengths.pin {
            let air = (f64::from(pin.air) * k) as f32;
            let (left, right) = pin.x.place(at.left, at.right, w, air);
            let (top, bottom) = pin.y.place(at.top, at.bottom, h, air);
            rect = Rect::from_ltrb(left, top, right, bottom);
        }
        let whole = Rect::from_ltrb(
            rect.left.round(),
            rect.top.round(),
            rect.right.round(),
            rect.bottom.round(),
        );
        let reach = l.scrollable_overflow_rect;
        let reach = (
            (rect.left + reach.right()).round() - whole.left,
            (rect.top + reach.bottom()).round() - whole.top,
        );
        let age = self.age;
        let moves = glides && !self.reduced && self.node(node).born.is_some();
        let n = self.node_mut(node);
        let by = (whole.left - n.rect.left, whole.top - n.rect.top);
        let shorter = n.rect.bottom - whole.bottom;
        (n.rect, n.scroll) = (whole, scroll);
        n.off = Rect::from_ltrb(
            rect.left - whole.left,
            rect.top - whole.top,
            rect.right - whole.right,
            rect.bottom - whole.bottom,
        );
        n.born.get_or_insert(age);
        if let Some(motion) = n.motion.as_mut().filter(|_| n.lengths.yields) {
            let whole = f64::from(u8::from(reach.1 <= whole.height()));
            motion.send(Moves::Opacity, Some(To(whole, (TRAY_K, TRAY_C))));
        }
        let mut inner = scroll;
        if let Kind::Scroll(s) = &mut n.kind {
            let (view, reach) = match s.axis {
                Axis::Vertical => (whole.height(), reach.1),
                Axis::Horizontal => (whole.width(), reach.0),
            };
            s.reach = reach;
            let (offset, had) = (s.scroll.offset, s.scroll.view);
            s.scroll.lay_out(s.axis, view, s.furthest(view));
            // Past its end now, it springs back to it, unless less than half of its view would show
            // anything.
            let shows = reach - offset >= view.min(had).min(reach) / 2.0;
            if moves && held.is_none() && shows {
                s.scroll.offset = offset;
            }
            if moves && s.axis == Axis::Vertical {
                s.end.pos += f64::from(if by.1 == 0.0 { shorter } else { 0.0 });
            }
            s.soft = (s.deep.map_or(SOFT_EDGE, f64::from) * k) as f32;
            inner = Some(node);
        }
        let mut gave_way = false;
        for i in 0..self.nodes.child_count(node) {
            let child = self.child(node, i);
            if self.node(child).removed {
                self.shift(child, by);
                continue;
            }
            let n = self.node(child);
            let (was, exact) = (n.rect, n.exact(n.rect));
            let stood = moves.then(|| self.glider(child)).flatten();
            self.settle(child, rect, inner, k, glides);
            if gave_way && moves {
                self.set_out(child, exact);
            }
            if let Some(from) = stood {
                self.glide_on(child, from, by, inner);
            }
            let n = self.node(child);
            gave_way |= n.lengths.yields && n.rect.height() != was.height();
            if let Some(gap) = self.node(child).lengths.clear {
                self.clear(child, node, i, ((f64::from(gap) * k) as f32).round());
            }
        }
        if let Some(held) = held {
            self.hold(node, held);
        }
    }

    /// Has the list `node`, which stood at `was` unrounded, go from there to where the line over it
    /// left it.
    fn set_out(&mut self, node: NodeId, was: Rect) {
        let n = self.node_mut(node);
        // Unrounded: its rows were rounded each from its own place, and are again.
        let is = n.exact(n.rect);
        let by = (was.top - is.top, was.bottom - is.bottom);
        if let Kind::Scroll(s) = &mut n.kind {
            if s.axis == Axis::Vertical && by.0 != 0.0 {
                s.start.pos += f64::from(by.0);
                s.end.pos += f64::from(by.1);
                if self.plate.space() == Some(id(node)) {
                    self.plate_off += by.0;
                }
            }
        }
    }

    /// Where the last layout put a node that glides.
    fn glider(&self, node: NodeId) -> Option<Rect> {
        let n = self.node(node);
        (n.glides() && n.born.is_some()).then_some(n.rect)
    }

    /// Has `node`, laid out anew in a parent that went `by`, set out for its place along `scroll` from
    /// the one it had.
    fn glide_on(&mut self, node: NodeId, from: Rect, by: (f32, f32), scroll: Option<NodeId>) {
        let to = self.node(node).rect;
        let off = match scroll.map(|s| self.axis(s)) {
            Some(Axis::Horizontal) => to.left - from.left - by.0,
            _ => to.top - from.top - by.1,
        };
        self.motion(node).behind.pos -= f64::from(off);
    }

    /// How far `node` stands from the start of `scroll` along it, px.
    fn in_scroll(&self, node: NodeId, scroll: NodeId) -> f32 {
        let (at, from) = (self.node(node).rect, self.node(scroll).rect);
        match self.axis(scroll) {
            Axis::Vertical => at.top - from.top,
            Axis::Horizontal => at.left - from.left,
        }
    }

    /// `scroll` as the last layout left it, if it is a carousel.
    fn held(&self, scroll: NodeId) -> Option<Held> {
        let Kind::Scroll(s) = &self.node(scroll).kind else {
            return None;
        };
        // One made since the last layout stands in no scroll yet.
        let stood = |n: &NodeId| {
            let node = self.nodes.get_node_context(*n)?;
            (node.scroll == Some(scroll)).then(|| (*n, self.in_scroll(*n, scroll)))
        };
        let children = (0..self.nodes.child_count(scroll)).map(|i| self.child(scroll, i));
        let children = children.filter(|n| !self.node(*n).removed);
        (s.to == Some(Follow::Start)).then(|| Held {
            offset: s.scroll.offset,
            current: s.current.and_then(|c| stood(&c.0)),
            all: children.filter_map(|n| stood(&n)).collect(),
        })
    }

    /// Keeps the current target of `scroll` where it was on screen before a layout, with each thing
    /// that was removed, and has every other thing the scroll holds set out from where it was. One that
    /// an [`Attr::MovesChildren`] moves sets out after the layout, as in any other container.
    fn hold(&mut self, scroll: NodeId, was: Held) {
        let by = was
            .current
            .map_or(0.0, |(n, at)| self.in_scroll(n, scroll) - at);
        let s = self.scrolled(scroll).expect("a scroll");
        s.scroll.offset = was.offset + by;
        s.scroll.clamp();
        let by = s.scroll.offset - was.offset;
        let own = self.node(scroll).moves_children;
        for (node, at) in was.all {
            if own && !self.node(node).glides() {
                continue;
            }
            let off = self.in_scroll(node, scroll) - at - by;
            if off.abs() > 0.01 {
                self.motion(node).behind.pos -= f64::from(off);
            }
        }
        let by = match self.axis(scroll) {
            Axis::Vertical => (0.0, by),
            Axis::Horizontal => (by, 0.0),
        };
        for i in 0..self.nodes.child_count(scroll) {
            let child = self.child(scroll, i);
            if self.node(child).removed {
                self.shift(child, by);
            }
        }
    }

    /// Has a new node that carries the [`Attr::Id`] of one that was removed and still leaves go on
    /// from there, in its place. In a carousel, whose cards have closed up since, it sets out from
    /// where the old one was.
    fn turn_back(&mut self) {
        fn called(tree: &Tree, at: NodeId, to: &mut Vec<NodeId>) {
            for i in 0..tree.nodes.child_count(at) {
                called(tree, tree.child(at, i), to);
            }
            if tree.node(at).id.is_some() && tree.node(at).motion.is_some() {
                to.push(at);
            }
        }
        if self.leaving.is_empty() {
            return;
        }
        let mut olds = Vec::new();
        for node in &self.leaving {
            called(self, *node, &mut olds);
        }
        for old in olds {
            let was = self.node(old);
            let same = |n: &Node| n.id == was.id && n.born == Some(self.age);
            let (Some(new), lit, scroll) = (self.find(self.root, &same), was.lit, was.scroll)
            else {
                continue;
            };
            let glides = |s: &NodeId| {
                self.nodes.parent(new) == scroll
                    && (!self.node(*s).moves_children || self.node(new).glides())
                    && matches!(&self.node(*s).kind, Kind::Scroll(s) if s.to == Some(Follow::Start))
            };
            let apart = (scroll.filter(glides))
                .map_or(0.0, |s| self.in_scroll(old, s) - self.in_scroll(new, s));
            if let Some(motion) = self.node_mut(old).motion.take() {
                self.motion(new).resume(&motion);
                self.motion(new).behind.pos += f64::from(apart);
                self.node_mut(new).lit = lit;
            }
            self.forget(old);
        }
        self.clear_away();
    }

    /// Moves `node`, the `i`th child of `parent`, under each pinned child before it that a leaf in
    /// it comes nearer to than `gap` pixels.
    fn clear(&mut self, node: NodeId, parent: NodeId, i: usize, gap: f32) {
        for j in 0..i {
            let before = self.node(self.child(parent, j));
            let pinned = before.lengths.pin.is_some() && !before.removed;
            let Some(rect) = pinned.then_some(before.rect) else {
                continue;
            };
            if self.meets(node, rect.with_outset((gap, gap))) {
                self.shift(node, (0.0, rect.bottom + gap - self.node(node).rect.top));
            }
        }
    }

    fn meets(&self, node: NodeId, rect: Rect) -> bool {
        match self.nodes.child_count(node) {
            0 => self.node(node).rect.intersects(rect),
            n => (0..n).any(|i| self.meets(self.child(node, i), rect)),
        }
    }

    fn shift(&mut self, node: NodeId, by: (f32, f32)) {
        self.node_mut(node).rect.offset(by);
        for i in 0..self.nodes.child_count(node) {
            self.shift(self.child(node, i), by);
        }
    }

    /// Lists the nodes a frame visits again, once an edit has moved one.
    pub(super) fn listed(&mut self) -> &Order {
        if self.order.is_none() {
            let mut order = Order::default();
            self.list(self.root, false, &mut order);
            self.order = Some(Box::new(order));
            self.keep_current();
            self.meet();
        }
        self.order.as_ref().expect("just listed")
    }

    /// Notes the first of the new targets that asks for focus, and each that is its scroll's current
    /// one.
    fn meet(&mut self) {
        let mut first = None;
        for i in 0..self.targets().len() {
            let target = self.targets()[i];
            let n = self.node_mut(target);
            if std::mem::replace(&mut n.met, true) {
                continue;
            }
            if n.autofocus {
                first = first.or(Some(target));
            }
            if n.current {
                self.make_current(target);
            }
        }
        self.comes = first.or(self.comes);
    }

    /// Finds each scroll's current target again among the ones it holds now. Where it is gone, the
    /// one that took its place is current, and gets the focus the gone one had, but for a scroll that
    /// only goes as needed: there [`Self::closes_up`] is set.
    fn keep_current(&mut self) {
        for i in 0..self.scrolls().len() {
            let scroll = self.scrolls()[i];
            let Some((on, at)) = self.scrolled(scroll).and_then(|s| s.current) else {
                continue;
            };
            let held = || {
                self.targets()
                    .iter()
                    .copied()
                    .filter(|t| self.around(*t) == Some(scroll))
            };
            let current = match held().position(|t| t == on) {
                Some(at) => Some((on, at)),
                None => held()
                    .enumerate()
                    .take(at + 1)
                    .last()
                    .map(|(at, t)| (t, at)),
            };
            let heir = current.map(|c| c.0).filter(|c| *c != on);
            let has_focus = self.focus == Some(on);
            let s = self.scrolled(scroll).expect("a scroll");
            let as_needed = s.to == Some(Follow::AsNeeded);
            s.rested &= current.is_some_and(|c| c.0 == on);
            s.current = current;
            if has_focus {
                self.closes_up = as_needed && heir.is_some();
                self.heir = heir.filter(|_| !as_needed);
            }
        }
    }

    /// The focus targets in tree order, as last [`Self::listed`].
    pub(super) fn targets(&self) -> &[NodeId] {
        self.order.as_ref().map_or(&[], |o| &o.targets)
    }

    /// The modal node on top ([`Attr::Modal`]), as last [`Self::listed`].
    pub(super) fn modal(&self) -> Option<NodeId> {
        self.order.as_ref()?.modal.as_ref().map(|m| m.0)
    }

    /// A modal node is up, also one that no frame has drawn yet.
    pub(crate) fn has_modal(&mut self) -> bool {
        self.listed().modal.is_some()
    }

    /// The targets that focus can go to: all, or those of the modal node on top.
    pub(super) fn reach(&self) -> &[NodeId] {
        match self.order.as_ref().and_then(|o| o.modal.clone()) {
            Some((_, at)) => &self.targets()[at],
            None => self.targets(),
        }
    }

    /// The node that shows it has focus: none while the platform's keyboard types into the open field,
    /// and none in a node with [`Attr::HidesFocus`].
    pub(super) fn shows_focus(&self) -> Option<NodeId> {
        let typed = self.order.as_ref().is_some_and(|o| o.typed);
        let stands = |n: &NodeId| self.nodes.get_node_context(*n).is_some();
        let hides = |n: NodeId| self.up(n).any(|n| self.node(n).hides_focus);
        self.focus.filter(|n| !typed && stands(n) && !hides(*n))
    }

    /// The node that the focus plate lies on ([`Node::is_ground`]), unless it is taken away.
    pub(super) fn under_plate(&self) -> Option<NodeId> {
        let on = NodeId::from(self.plate.space()?.0);
        self.nodes.get_node_context(on).map(|_| on)
    }

    /// The scrolls, as last [`Self::listed`].
    pub(super) fn scrolls(&self) -> &[NodeId] {
        self.order.as_ref().map_or(&[], |o| &o.scrolls)
    }

    /// The scrolls in what leaves, as last [`Self::listed`].
    pub(super) fn coasting(&self) -> &[NodeId] {
        self.order.as_ref().map_or(&[], |o| &o.coasting)
    }

    /// The nodes that move by themselves, as last [`Self::listed`].
    pub(super) fn moving(&self) -> &[NodeId] {
        self.order.as_ref().map_or(&[], |o| &o.moving)
    }

    /// How much of the room at the foot of the tree a modal node has, 0–1: less on its way in or out.
    pub(crate) fn covered(&self) -> f64 {
        let there = |n: &NodeId| self.node(*n).motion.as_ref().map_or(1.0, |m| m.there());
        let modal = |n: &&NodeId| self.node(**n).modal;
        let moving = self.moving().iter().filter(modal).map(there);
        let on = self.modal().as_ref().map(there);
        moving.chain(on).fold(0.0, f64::max)
    }

    /// How far the shell's trays are to reach in over the tree from its top and from its bottom, px:
    /// as deep as what stands there over them ([`Attr::Over`]), and a run-up more over a list that
    /// runs on under them ([`Attr::Under`]). That grows with what is scrolled under the tray, and
    /// shrinks with what is left to scroll, so that a list is sharp at its start and at its end.
    pub(crate) fn trays(&self) -> (f32, f32) {
        let RunsOn { over, past, leads } = self.runs_on();
        // A modal node has the bottom to itself.
        let free = 1.0 - self.covered() as f32;
        (
            over[0] + leads[0] * past[0],
            over[1] * free + leads[1] * past[1],
        )
    }

    /// How far the shell's trays reach in at the most over the two ends of `list`, past what stands over
    /// them there, px. That is a run-up, or more where the shell's own words need it ([`Frame::trays`]).
    /// The row in focus stays as far from both ends. A low list keeps the room of two rows between them.
    pub(super) fn leads(&self, list: NodeId) -> [f32; 2] {
        let Kind::Scroll(s) = &self.node(list).kind else {
            return [0.0; 2];
        };
        let (Some(under), k) = (s.under, self.scale()) else {
            return [0.0; 2];
        };
        let share = (f64::from(under) / TRAY_LEAD).min(1.0);
        let high = f64::from(self.node(list).rect.height()) / k;
        let most = ((high - LIST_FLOOR) / 2.0).max(TRAY_LEAD);
        let over = self.over(list).map(|over| f64::from(over) / k);
        let lead = |i: usize| (self.trays[i] - over[i]).clamp(TRAY_LEAD, most) * share * k;
        [lead(0) as f32, lead(1) as f32]
    }

    /// How deep the parts are that stand over the shell's trays above `list` and under it, px. What
    /// stands beside it there lies on the tray too, and needs none of it.
    fn over(&self, list: NodeId) -> [f32; 2] {
        let view = self.node(list).rect;
        let all = self.order.as_ref().map_or(&[][..], |o| &o.over);
        let mut deep = [0.0; 2];
        for r in all.iter().map(|(n, _)| self.node(*n).rect) {
            if r.center_y() < view.top {
                deep[0] += r.height();
            } else if r.center_y() > view.bottom {
                deep[1] += r.height();
            }
        }
        deep
    }

    /// What of the tree runs on under the shell's trays.
    pub(crate) fn runs_on(&self) -> RunsOn {
        let list = self
            .scrolls()
            .iter()
            .find_map(|n| match &self.node(*n).kind {
                Kind::Scroll(s) => Some((n, s.under?, s.scroll.offset, s.scroll.max)),
                _ => None,
            });
        let Some((list, under, offset, max)) = list else {
            return RunsOn::default();
        };
        let free = 1.0 - self.covered() as f32;
        let run_up = under * self.scale() as f32;
        let past = |left: f32| (left / run_up.max(1.0)).clamp(0.0, 1.0) * free;
        RunsOn {
            over: self.over(*list),
            past: [past(offset), past(max - offset)],
            leads: self.leads(*list),
        }
    }

    /// `leaves`: `node` stands in something on its way out. What has left is not listed. A tree that
    /// leaves as a whole keeps its focus and its look, and takes no input ([`super::input`]).
    fn list(&self, node: NodeId, leaves: bool, order: &mut Order) {
        let n = self.node(node);
        let first = order.targets.len();
        let before = order.modal.take();
        if n.focusable.is_some() && !leaves {
            order.targets.push(node);
        }
        match n.kind {
            Kind::Scroll(_) if leaves => order.coasting.push(node),
            Kind::Scroll(_) => order.scrolls.push(node),
            Kind::Window(_) if !leaves => order.windows.push(node),
            Kind::Mount(Some(_)) => order.mounts.push(node),
            _ => {}
        }
        if n.motion.is_some() {
            order.moving.push(node);
        }
        if n.modal {
            order.modals.push(node);
        }
        if !leaves && (n.listens.iter()).any(|l| matches!(*l, "room" | "shows" | "scrolled")) {
            order.rooms.push(node);
        }
        order.typed |= !leaves && n.input.as_ref().is_some_and(|i| i.system);
        for i in 0..self.nodes.child_count(node) {
            let child = self.child(node, i);
            let n = self.node(child);
            if !n.gone() {
                self.list(child, leaves || n.leaves(), order);
            }
        }
        let held = first..order.targets.len();
        if self.node(node).over {
            order.over.push((node, held.clone()));
        }
        if order.modal.is_none() {
            let own = (self.node(node).modal && !leaves).then_some((node, held));
            order.modal = own.or(before);
        }
    }
}

/// A node asked about more widths than this, as while its room changes size, counts as resized with
/// any change of its content. Measuring it at each of them again would cost more than a layout.
const ASKED: usize = 8;

/// The size a node without children wants, px, at most `width` wide.
fn measure(kind: &Kind, ui: &Frame, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
    match kind {
        Kind::Paint(Some(p)) => {
            let width = width.map(|w| (f64::from(w) / k) as f32);
            let (w, h) = p.painter.measure(fonts, k, width);
            ((f64::from(w) * k) as f32, (f64::from(h) * k) as f32)
        }
        Kind::Str(words, style, tone) => {
            let font = fonts.at(*style, k);
            // A pixel over the advance, so that rounding never wraps a line that fits.
            let whole = font.measure(words).ceil() + 1.0;
            let w = width.map_or(whole, |w| w.min(whole));
            let h = font.leading_height(words, ui.ink(*tone), f64::from(w));
            (w, h as f32)
        }
        _ => (0.0, 0.0),
    }
}
