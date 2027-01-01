//! What stands over a page: the [`Bar`], with the console's tabs or a [`TitleLine`] at its left and
//! the [`Chip`]s at its right.
//!
//! The bar steps down with its own width. A medium one has the chips without their names, and over the
//! tabs where those have no room beside them. A narrow one has two rows: the chips, and under them the
//! tabs, a size smaller. A title line stands there alone.
//!
//! Every screen reader hears a chip's name, drawn or not.

use super::page::{take, Area};
use super::rows::{broken, fitted, mark as line_icon};
use super::Face;
use crate::glyphs::{battery_pip, pad_mark};
use crate::icons::Icon;
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::theme::{
    fill, panel, size, space, surface, wash, Fonts, Frame, PanelStroke, Tone, Type, Width, W,
};
use crate::view::prelude::*;
use crate::widgets::avatar::{draw_badge, BADGE, BADGE_CORNER};
use crate::widgets::framed::{draw_facts, drawn_facts, LEADING};
use crate::widgets::{tag, Tag};
use pf_client_core::host_status::Tile;
use pf_client_core::menu_nav::{MenuDir, PadBattery};
use skia_safe::{Canvas, RRect, Rect};

/// The middle of the tabs and the chips from the top of the screen, design units.
const MIDDLE: f64 = 42.0;
/// Between two chips.
const CHIP_GAP: f64 = 10.0;
/// Two rows: over the chips, and between those and the row of the tabs.
const NARROW_TOP: f64 = 14.0;
const NARROW_GAP: f64 = 6.0;
/// A tab takes a press this high. The plate behind it is less high.
const TAB_PRESS: f64 = 44.0;
const TAB_CORNER: f64 = 10.0;
/// A tab's sides to its word, and between two tabs: wide, and on a narrow bar.
const TAB_PAD: [f64; 2] = [10.0, 8.0];
const TAB_GAP: f64 = 4.0;
/// The pill that the tabs stand in on a picture, wide and narrow: its height, how far left it starts,
/// and from its ends to the first and the last word.
const PILL_H: [f64; 2] = [48.0, 40.0];
const PILL_LEFT: [f64; 2] = [28.0, 8.0];
const PILL_PAD: [f64; 2] = [20.0, 14.0];

/// What a chip and a title line show before their words.
#[derive(Clone, PartialEq)]
pub(crate) enum Mark {
    /// An icon in the ink of the words. In a title line it has a tile.
    Icon(Icon),
    /// A controller by the outline of its kind.
    Pad(Icon),
    /// A host: its system's mark on a tile, else its first letter. The tile is grey while the host is
    /// not `on`, and an outline while nobody knows.
    Host {
        name: String,
        os: String,
        on: Option<bool>,
    },
    /// What is not on this device yet: a thing to add by its `icon`, or a host that was found, as
    /// [`Mark::Host`] marks it. Its tile is dashed.
    Offered {
        icon: Option<Icon>,
        name: String,
        os: String,
    },
    /// A player's number.
    Player(Tag),
}

impl Mark {
    /// Draws it in a square of `side` px. An icon is `line` px large in there.
    fn draw(&self, (canvas, ui, fonts): Pen, at: Rect, line: f64, tone: Tone, k: f64) {
        let (x, y, side) = (at.left.into(), at.top.into(), f64::from(at.width()));
        let (cy, inset) = (f64::from(at.center_y()), (side - line) / 2.0);
        match self {
            Mark::Icon(icon) => {
                line_icon(canvas, *icon, x + inset, cy, line / k, k, ui.ink(tone));
            }
            Mark::Pad(icon) => pad_mark(canvas, *icon, x + inset, cy, line, k, ui.ink(tone)),
            Mark::Host { name, os, on } => {
                let tile = match on {
                    Some(true) => Tile::Lit,
                    Some(false) => Tile::Asleep,
                    None => Tile::Outline,
                };
                draw_badge(canvas, ui, fonts, name, os, tile, x, y, side / BADGE);
            }
            Mark::Offered { icon, name, os } => {
                let ink = ui.ink(tone);
                let round = (side * BADGE_CORNER / BADGE / k) as f32;
                let edge = PanelStroke::EdgeDashed;
                panel(canvas, ui, at, round, None, edge, k as f32);
                let box_ = at.with_inset((inset as f32, inset as f32));
                if let Some(icon) = icon {
                    line_icon(canvas, *icon, x + inset, cy, line / k, k, ink);
                } else if let Some(path) = crate::os_marks::os_mark(os, box_) {
                    canvas.draw_path(&path, &fill(ink));
                } else {
                    let first = name.trim().chars().next().into_iter();
                    let letter: String = first.flat_map(char::to_uppercase).collect();
                    let font = fonts.at(Type::FIELD, k);
                    font.mid_centered(canvas, &letter, at.center_x().into(), cy, ink);
                }
            }
            Mark::Player(player) => tag(canvas, ui, fonts, *player, at),
        }
    }
}

type Pen<'a> = (&'a Canvas, &'a Frame, &'a Fonts);

/// The dot that says whether a host answers.
const DOT: f64 = 7.0;
/// The light round it while the host does.
const GLOW: f64 = 13.0;
const GLOW_INK: f32 = 0.18;

fn dot(canvas: &Canvas, ui: &Frame, x: f64, cy: f64, on: bool, k: f64) {
    let at = ((x + DOT / 2.0 * k) as f32, cy as f32);
    let pale = ui.ink.scrim.r > 0.5;
    let ink = match on {
        false => ui.ink(Tone::OFF),
        true => ui.online(),
    };
    let own = |share: f32| skia_safe::Color4f {
        a: ink.a * share,
        ..ink
    };
    if on && !pale && !ui.reduced_ui {
        canvas.draw_circle(at, (GLOW / 2.0 * k) as f32, &fill(own(GLOW_INK)));
    }
    canvas.draw_circle(at, (DOT / 2.0 * k) as f32, &fill(ink));
}

/// A chip's corner, and the strength of the wash under one that names no host.
const CHIP_CORNER: f64 = 13.0;
const CHIP_WASH: f32 = 0.03;
/// From its side to its words, and to the tile of a host.
const CHIP_PAD: f64 = 12.0;
const CHIP_PAD_TILE: f64 = 6.0;
/// Between two of its parts, and in a chip with a host's tile.
const PART_GAP: f64 = 7.0;
const PART_GAP_HOST: f64 = 9.0;
/// A host's tile, a controller's outline, a player's number, a chevron, a battery.
const CHIP_TILE: f64 = 22.0;
const CHIP_ICON: f64 = 15.0;
const CHIP_TAG: f64 = 18.0;
const CHIP_TAG_GAP: f64 = 4.0;
/// From what is no word to the chip's end: as far as a player's number is from its top.
const CHIP_PAD_MARK: f64 = (size::CHIP_H - CHIP_TAG) / 2.0;
const CHEVRON: f64 = 14.0;
const BATTERY: f64 = 22.0;
/// The most a name takes. A longer one ends in an ellipsis.
const NAME_MAX: f64 = 200.0;
/// The words of a chip that names no host.
const CHIP_WORDS: Type = Type {
    size: Type::FINE.size,
    weight: W::Medium,
};

/// A mark and words on glass: the controllers in use, a host. With `onpick` it is a focus target.
#[component]
pub(crate) fn Chip(
    id: Option<String>,
    mark: Mark,
    /// Its name.
    label: String,
    /// The name is not drawn.
    #[props(default)]
    bare: bool,
    /// The numbers of the players, after the name.
    #[props(default)]
    tags: Vec<Tag>,
    /// The charge of the controller.
    battery: Option<PadBattery>,
    /// Whether the host answers, as a dot. A host's chip keeps its place free while nobody knows.
    online: Option<bool>,
    /// It opens something: a chevron.
    #[props(default)]
    opens: bool,
    /// It stands on a title's picture.
    #[props(default)]
    on_picture: bool,
    onpick: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let glass = Glass {
        name: (!bare).then(|| label.clone()),
        mark,
        tags,
        battery,
        online,
        opens,
        on_picture,
    };
    rsx! {
        paint {
            id,
            label,
            focusable: onpick.map(|_| CHIP_CORNER),
            outset: space::CHIP_OUTSET,
            // A long name gives way to what else the bar has.
            least: (!bare).then_some(size::CHIP_H),
            painter: Painted::new(glass),
            onactivate: move |_| onpick.iter().for_each(|f| f.call(())),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
        }
    }
}

#[derive(PartialEq)]
struct Glass {
    mark: Mark,
    name: Option<String>,
    tags: Vec<Tag>,
    battery: Option<PadBattery>,
    online: Option<bool>,
    opens: bool,
    on_picture: bool,
}

/// One part of a chip after its mark.
enum Part<'a> {
    Name(&'a str),
    Dot(Option<bool>),
    Battery(PadBattery),
    Tags(&'a [Tag]),
    Chevron,
}

impl Glass {
    fn is_host(&self) -> bool {
        matches!(self.mark, Mark::Host { .. })
    }

    /// How its name is set.
    fn words(&self) -> (Type, Tone) {
        match self.is_host() {
            true => (Type::STRONG, Tone::FULL),
            false => (CHIP_WORDS, Tone::SECOND),
        }
    }

    /// The mark's side and the gap between two parts.
    fn lay(&self) -> (f64, f64) {
        match self.mark {
            Mark::Host { .. } | Mark::Offered { .. } => (CHIP_TILE, PART_GAP_HOST),
            Mark::Player(_) => (CHIP_TAG, PART_GAP),
            Mark::Icon(_) | Mark::Pad(_) => (CHIP_ICON, PART_GAP),
        }
    }

    /// Its parts after the mark, each with its width, design units.
    fn parts(&self, fonts: &Fonts, k: f64) -> Vec<(Part<'_>, f64)> {
        let name = self.name.as_deref().map(|name| {
            let own = f64::from(fonts.at(self.words().0, k).measure(name)) / k;
            (Part::Name(name), own.min(NAME_MAX))
        });
        let n = self.tags.len() as f64;
        let tags = n * (CHIP_TAG + CHIP_TAG_GAP) - CHIP_TAG_GAP;
        [
            name,
            self.battery.map(|b| (Part::Battery(b), BATTERY)),
            (n > 0.0).then_some((Part::Tags(&self.tags), tags)),
            (self.is_host() || self.online.is_some()).then_some((Part::Dot(self.online), DOT)),
            self.opens.then_some((Part::Chevron, CHEVRON)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// From its sides to the first and to the last part.
    fn pads(&self) -> (f64, f64) {
        let left = if self.is_host() {
            CHIP_PAD_TILE
        } else {
            CHIP_PAD
        };
        let words = self.name.is_some() && self.tags.is_empty();
        (left, if words { CHIP_PAD } else { CHIP_PAD_MARK })
    }
}

impl Painter for Glass {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let ((left, right), (side, gap)) = (self.pads(), self.lay());
        let parts = self.parts(fonts, k).into_iter().map(|(_, w)| gap + w);
        let wide = left + side + parts.sum::<f64>() + right;
        (wide as f32, size::CHIP_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        if self.on_picture {
            surface::on_picture(canvas, ui, rect, CHIP_CORNER, k);
        } else if self.is_host() {
            surface::rest(canvas, ui, rect, CHIP_CORNER, k);
        } else {
            let (round, line) = (CHIP_CORNER as f32, PanelStroke::FLOAT);
            let wash = Some(ui.fg(CHIP_WASH));
            panel(canvas, ui, rect, round, wash, line, k as f32);
        }
        let light = ui.on_dark().filter(|_| self.on_picture);
        let ui = light.as_ref().unwrap_or(ui);
        let (side, gap) = self.lay();
        let (style, tone) = self.words();
        let cy = f64::from(rect.center_y());
        let mut x = f64::from(look.room.left) + self.pads().0 * k;
        let lacks = f64::from(self.measure(fonts, k, None).0) * k - f64::from(look.room.width());
        let square = |x: f64, side: f64| {
            let (side, top) = ((side * k) as f32, cy - side / 2.0 * k);
            Rect::from_xywh(x as f32, top as f32, side, side)
        };
        let pen = (canvas, ui, fonts);
        self.mark.draw(pen, square(x, side), side * k, tone, k);
        x += side * k;
        for (part, mut wide) in self.parts(fonts, k) {
            x += gap * k;
            match part {
                Part::Name(name) => {
                    wide = (wide - lacks.max(0.0) / k).max(0.0);
                    let words = fonts.at(style, k);
                    fitted(canvas, &words, name, x, cy, ui.ink(tone), wide * k);
                }
                Part::Dot(on) => on.iter().for_each(|on| dot(canvas, ui, x, cy, *on, k)),
                Part::Battery(b) => battery_pip(canvas, ui, x, cy, BATTERY * k, k, b),
                Part::Tags(tags) => {
                    for (i, t) in tags.iter().enumerate() {
                        let x = x + i as f64 * (CHIP_TAG + CHIP_TAG_GAP) * k;
                        tag(canvas, ui, fonts, *t, square(x, CHIP_TAG));
                    }
                }
                Part::Chevron => {
                    let icon = crate::icons::CHEVRON_DOWN;
                    line_icon(canvas, icon, x, cy, CHEVRON, k, ui.ink(Tone::SECOND));
                }
            }
            x += wide * k;
        }
    }
}

/// The controllers in use, for their chip in the bar.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pads {
    /// The outline of the first one, its name and its charge.
    pub(crate) icon: Icon,
    pub(crate) name: String,
    pub(crate) battery: Option<PadBattery>,
    /// The numbers of the players who hold one.
    pub(crate) players: Vec<Tag>,
}

/// The host that the console is on.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OnHost {
    pub(crate) name: String,
    /// Its system, as the host names it.
    pub(crate) os: String,
    /// It answers. `None`: nobody knows yet.
    pub(crate) on: Option<bool>,
}

/// Who plays.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Person {
    pub(crate) name: String,
    /// [`Face`]'s.
    pub(crate) accent: Option<String>,
    pub(crate) picture: Option<String>,
}

/// The band over a page, [`size::BAR_BAND`] high and as wide as its screen.
///
/// A chip has its name where the bar has room for that, and with two players or more the controllers'
/// name gives way to their numbers. Focus finds the parts as `pads`, `host`, `person` and `tab 0`.
#[component]
pub(crate) fn Bar(
    /// The roots of the console.
    #[props(default)]
    tabs: Vec<String>,
    /// The current one.
    #[props(default)]
    at: usize,
    pads: Option<Pads>,
    host: Option<OnHost>,
    person: Option<Person>,
    /// The page's room is a title's picture.
    #[props(default)]
    on_picture: bool,
    /// The tabs stand in a pill, as they do on a picture. While a page takes the place of theirs they go
    /// by the page that they belong to, or the pill would move them on their way out.
    in_pill: Option<bool>,
    /// The roots as whose strength the tabs show, while a page that was pushed comes or goes.
    tabs_as: Option<FadesAs>,
    /// Another tab, or a press on the current one. Without it the tabs take no focus.
    ontab: Option<EventHandler<usize>>,
    /// OK on the current tab, which leads into its page.
    onpick: Option<EventHandler<()>>,
    /// OK on a chip and on the face. One without it takes no focus.
    onpads: Option<EventHandler<()>>,
    onhost: Option<EventHandler<()>>,
    onperson: Option<EventHandler<()>>,
    /// A [`TitleLine`], in the place of the tabs on a page that was pushed.
    children: Element,
) -> Element {
    let mut area = use_signal(Area::default);
    let narrow = area().width() == Width::Narrow;
    let bare = area().width() != Width::Wide;
    let pushed = tabs.is_empty();
    // How wide each tab and the chips are, for whether they have room beside each other.
    let mut runs = use_signal(Vec::<f64>::new);
    let mut chips = use_signal(|| 0.0);
    let pads = pads.map(|pads| {
        let numbers = bare || pads.players.len() > 1;
        rsx! {
            Chip {
                id: "pads",
                mark: Mark::Pad(pads.icon),
                label: pads.name,
                bare: numbers,
                tags: if numbers { pads.players } else { Vec::new() },
                battery: pads.battery.filter(|_| !numbers),
                on_picture,
                onpick: onpads,
            }
        }
    });
    let host = host.map(|OnHost { name, os, on }| {
        rsx! {
            Chip {
                id: "host",
                label: name.clone(),
                mark: Mark::Host { name, os, on },
                // A narrow bar has a row for the chips alone.
                bare: bare && !narrow,
                online: on,
                opens: true,
                on_picture,
                onpick: onhost,
            }
        }
    });
    let person = person.map(
        |Person {
             name,
             accent,
             picture,
         }| {
            rsx! { Face { id: "person", name, accent, picture, onpick: onperson } }
        },
    );
    let inset = area().edge();
    let step = usize::from(narrow);
    let in_pill = in_pill.unwrap_or(on_picture);
    let strip = rsx! {
        Strip {
            tabs, at, narrow, in_pill, ontab, onpick,
            onwide: move |(i, w): (usize, f64)| {
                if runs.peek().get(i) != Some(&w) {
                    let mut runs = runs.write();
                    let n = runs.len().max(i + 1);
                    runs.resize(n, 0.0);
                    runs[i] = w;
                }
            },
        }
    };
    let (lead, tail) = match in_pill {
        true => (PILL_LEFT[step], 2.0 * (PILL_PAD[step] - TAB_PAD[step])),
        false => (inset - TAB_PAD[step], 0.0),
    };
    let tabs_w: f64 = runs().iter().map(|w| w + TAB_GAP).sum::<f64>() + lead + tail;
    let crowded = bare && !narrow && tabs_w + space::CARD_GAP + chips() + inset > area().w;
    let tabs_at = |top: f64| {
        rsx! {
            column { fill: true, fades_as: tabs_as.clone(),
                column { height: top }
                row { fill: true, height: TAB_PRESS, center: true,
                    column { width: lead }
                    {strip.clone()}
                }
            }
        }
    };
    let titled = pushed || tabs_as.is_some();
    let all = Pin {
        x: Align::Fill,
        y: Align::Fill,
        air: 0.0,
    };
    // The tabs and what stands in their place can be there at once, so neither moves the other.
    let title = rsx! {
        column { pin: all,
            row { fill: true, height: 2.0 * MIDDLE,
                column { width: inset }
                column { grow: true, least: 0.0,
                    if titled {
                        {children}
                    }
                }
                if narrow {
                    column { width: inset }
                }
            }
        }
    };
    rsx! {
        column {
            fill: true,
            height: size::BAR_BAND,
            dark: on_picture,
            // The shell's background is in the same tree, and would lie over the plate of a chip.
            ground: true,
            onroom: move |e| take(&mut area, &e),
            if !area().known() {
            } else if narrow {
                if !pushed {
                    column { fill: true, fades_as: tabs_as,
                        column { height: NARROW_TOP }
                        row { fill: true, height: size::CHIP_H, line: true,
                            column { width: inset }
                            {pads}
                            column { grow: true, least: CHIP_GAP }
                            row { least: 0.0, gap: CHIP_GAP, {host} {person} }
                            column { width: inset }
                        }
                        column { height: NARROW_GAP }
                        row { fill: true, height: TAB_PRESS, center: true,
                            column { width: lead }
                            {strip}
                        }
                    }
                }
                {title}
            } else {
                if crowded && !pushed {
                    column { pin: all, {tabs_at(NARROW_TOP + size::CHIP_H + NARROW_GAP)} }
                }
                row { fill: true, height: 2.0 * MIDDLE,
                    // The names on the chips give way to the tabs, on a pushed page too: a push does
                    // not move them.
                    column {
                        grow: true,
                        least: if crowded { 0.0 } else { tabs_w },
                        height: 2.0 * MIDDLE,
                        if !crowded && !pushed {
                            {tabs_at(MIDDLE - TAB_PRESS / 2.0)}
                        }
                        {title}
                    }
                    column { width: space::CARD_GAP }
                    column { least: (!bare).then_some(0.0),
                        column {
                            height: if crowded { NARROW_TOP } else { MIDDLE - size::CHIP_H / 2.0 },
                        }
                        row {
                            line: true,
                            least: (!bare).then_some(0.0),
                            gap: CHIP_GAP,
                            onroom: move |e: Event<(f64, f64)>| {
                                if *chips.peek() != e.data().0 {
                                    chips.set(e.data().0);
                                }
                            },
                            {pads}
                            {host}
                            {person}
                        }
                    }
                    column { width: inset }
                }
            }
        }
    }
}

/// The tabs. Only the current one is a focus target: a step along them goes to the next one. A step
/// past the last one, to the chips, is the console's. A row that has no room for them scrolls.
#[component]
fn Strip(
    tabs: Vec<String>,
    at: usize,
    narrow: bool,
    in_pill: bool,
    ontab: Option<EventHandler<usize>>,
    onpick: Option<EventHandler<()>>,
    /// How wide a tab is.
    onwide: EventHandler<(usize, f64)>,
) -> Element {
    let step = usize::from(narrow);
    let last = tabs.len().saturating_sub(1);
    let to = move |i: usize| ontab.iter().for_each(|f| f.call(i));
    let end = in_pill.then(|| {
        rsx! { column { width: PILL_PAD[step] - TAB_PAD[step] - TAB_GAP } }
    });
    let go = move |e: Event<MenuDir>| {
        let next = match *e.data() {
            MenuDir::Left => at.checked_sub(1),
            MenuDir::Right => Some(at + 1).filter(|to| *to <= last),
            MenuDir::Up | MenuDir::Down => None,
        };
        if let Some(next) = next {
            e.prevent_default();
            to(next);
        }
    };
    rsx! {
        column { least: 0.0,
            if in_pill {
                paint {
                    pin: Pin { x: Align::Fill, y: Align::Middle, air: 0.0 },
                    height: PILL_H[step],
                    painter: Painted::new(Plate),
                }
            }
            scroll {
                sideways: true,
                least: 0.0,
                height: TAB_PRESS,
                gap: TAB_GAP,
                follow: Follow::Current,
                {end.clone()}
                for (i, label) in tabs.into_iter().enumerate() {
                    column {
                        key: "{i}",
                        onroom: move |e: Event<(f64, f64)>| onwide.call((i, e.data().0)),
                        onpointer: move |e: Event<Touched>| match e.data().kind {
                            PointerKind::Press => to(i),
                            PointerKind::Move => e.prevent_default(),
                            _ => {}
                        },
                        column { height: (TAB_PRESS - size::TAB_H) / 2.0 }
                        paint {
                            id: "tab {i}",
                            height: size::TAB_H,
                            focusable: ontab.filter(|_| i == at).map(|_| TAB_CORNER),
                            label: "{label}",
                            painter: Painted::new(Name { label, on: i == at, narrow }),
                            onmove: go,
                            onactivate: move |_| onpick.iter().for_each(|f| f.call(())),
                        }
                    }
                }
                {end}
            }
        }
    }
}

/// What the tabs stand in on a picture.
#[derive(PartialEq)]
struct Plate;

impl Painter for Plate {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let round = f64::from(rect.height()) / 2.0 / k;
        surface::on_picture(canvas, ui, rect, round, k);
    }
}

#[derive(PartialEq)]
struct Name {
    label: String,
    on: bool,
    narrow: bool,
}

impl Name {
    fn look(&self) -> (Type, f64) {
        match self.narrow {
            true => (Type::TILE, TAB_PAD[1]),
            false => (Type::TAB, TAB_PAD[0]),
        }
    }
}

impl Painter for Name {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let (style, pad) = self.look();
        let words = f64::from(fonts.at(style, k).measure(&self.label)) / k;
        ((words + 2.0 * pad) as f32, size::TAB_H as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, _: Rect, k: f64, look: &Look) {
        let ink = ui.ink(if self.on { Tone::FULL } else { Tone::THIRD });
        let (cx, cy) = (look.room.center_x().into(), look.room.center_y().into());
        (fonts.at(self.look().0, k)).mid_centered(canvas, &self.label, cx, cy, ink);
    }
}

/// How far a title line's middle lies under the chips'.
const TITLE_DOWN: f64 = 6.0;
/// Between the mark and the words, and between the name and the line under it.
const TITLE_GAP: f64 = 16.0;
const STATE_GAP: f64 = 7.0;
/// A controller's outline or an icon on its tile.
const TITLE_ICON: f64 = 24.0;
/// The sizes of a name in turn, each where the one before has no room.
const TITLE_SIZES: [Type; 3] = [Type::TITLE, Type::SECTION, Type::NAME];
/// The most that a name and what stands under it take of [`size::BAR_BAND`]'s height, and from one line
/// to the next where that goes on over several.
const TITLE_HIGH: f64 = 90.0;
const STATE_PITCH: f64 = 1.3;

/// What a pushed page is about, in the place of the tabs: a mark, its name, and one line of state. A name
/// that has no room is set smaller, then on two lines. What stands under it goes on over as many lines as
/// the bar is high, and an icon gives them its room where they are longer than that. Only what is longer
/// all the same ends in an ellipsis. It keeps its height under the top of the bar by itself.
#[component]
pub(crate) fn TitleLine(
    /// What finds its place by name: that is as high as what it draws.
    id: Option<String>,
    mark: Option<Mark>,
    name: String,
    /// The line under the name, part by part.
    #[props(default)]
    state: Vec<String>,
    /// Whether what it names answers, as a dot before that line.
    online: Option<bool>,
) -> Element {
    rsx! {
        column { fill: true,
            column { fill: true, height: 2.0 * (MIDDLE + TITLE_DOWN),
                column { grow: true }
                paint {
                    id,
                    fill: true,
                    label: name.clone(),
                    painter: Painted::new(Title { mark, name, state, online }),
                }
                column { grow: true }
            }
        }
    }
}

#[derive(PartialEq)]
struct Title {
    mark: Option<Mark>,
    name: String,
    state: Vec<String>,
    online: Option<bool>,
}

/// The size of a name, its lines and those under it.
type Laid = (Type, Vec<String>, Vec<String>);

impl Title {
    /// How large the name is, its lines, and those under it, in `room` px. One line under it stays in its
    /// parts, which the painter sets by itself.
    fn laid(&self, fonts: &Fonts, room: f64, k: f64) -> Laid {
        let small = fonts.at(Type::CAPTION, k);
        let dot = self.online.map_or(0.0, |_| DOT + space::MARK_GAP);
        let parts = self.state.iter().map(|part| f64::from(small.measure(part)));
        let between = 2.0 * space::FACT_GAP + size::FACT_DOT;
        let gaps = self.state.len().saturating_sub(1) as f64 * between;
        let one = parts.sum::<f64>() + (gaps + dot) * k <= room;
        let said = self.state.join(" \u{b7} ");
        let under = |most: usize| match (one, self.state.is_empty()) {
            (_, true) => Vec::new(),
            (true, _) => vec![said.clone()],
            _ => broken(&small, &said, room - dot * k, most),
        };
        let fits = |style: &Type| {
            let name = f64::from(fonts.at(*style, k).measure(&self.name)) <= room;
            name && title_high(*style, 1, under(usize::MAX).len()) <= TITLE_HIGH
        };
        if let Some(style) = TITLE_SIZES.into_iter().find(fits) {
            return (style, vec![self.name.clone()], under(usize::MAX));
        }
        let style = Type::NAME;
        let name = broken(&fonts.at(style, k), &self.name, room, 2);
        let free = |n: &usize| title_high(style, name.len(), *n) <= TITLE_HIGH;
        let most = (1..=TITLE_HIGH as usize).take_while(free).last();
        (style, name, under(most.unwrap_or(1)))
    }

    /// Whether `room` px hold all of it.
    fn whole(&self, fonts: &Fonts, room: f64, k: f64) -> bool {
        let (style, name, state) = self.laid(fonts, room, k);
        let under = room - self.online.map_or(0.0, |_| (DOT + space::MARK_GAP) * k);
        let holds = |style: Type, lines: &[String], room: f64| {
            let words = fonts.at(style, k);
            (lines.iter()).all(|line| f64::from(words.measure(line)) <= room + 0.5)
        };
        holds(style, &name, room) && holds(Type::CAPTION, &state, under)
    }

    /// The mark, where `room` px have a place for it, and the words as [`Self::laid`] sets them beside it.
    fn set(&self, fonts: &Fonts, room: f64, k: f64) -> (Option<&Mark>, Laid) {
        let beside = room - (BADGE + TITLE_GAP) * k;
        let kept = |mark: &&Mark| !matches!(mark, Mark::Icon(_)) || self.whole(fonts, beside, k);
        let mark = self.mark.as_ref().filter(kept);
        let room = if mark.is_some() { beside } else { room };
        (mark, self.laid(fonts, room, k))
    }
}

/// How high `lines` of a name at `style` are with `under` lines under them, design units.
fn title_high(style: Type, lines: usize, under: usize) -> f64 {
    let state = match under {
        0 => 0.0,
        1 => STATE_GAP + Type::CAPTION.size * LEADING,
        n => STATE_GAP + Type::CAPTION.size * STATE_PITCH * n as f64,
    };
    style.size * LEADING * lines as f64 + state
}

impl Painter for Title {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let room = width.map_or(f64::INFINITY, |w| f64::from(w) * k);
        let (mark, (style, name, state)) = self.set(fonts, room, k);
        let mark = mark.map_or(0.0, |_| BADGE);
        let high = title_high(style, name.len(), state.len()).max(mark);
        // Whole pixels more or less than a mark, above and below: every title has its middle on one row.
        let more = ((high - BADGE) / 2.0 * k).ceil() / k;
        (0.0, (BADGE + 2.0 * more) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (mut x, end) = (f64::from(look.room.left), f64::from(look.room.right));
        let cy = f64::from(rect.center_y());
        let (mark, (style, name, state)) = self.set(fonts, end - x, k);
        if let Some(mark) = mark {
            let side = (BADGE * k) as f32;
            let top = (rect.center_y() - side / 2.0).round();
            let at = Rect::from_xywh(x as f32, top, side, side);
            if matches!(mark, Mark::Icon(_) | Mark::Pad(_)) {
                let round = (BADGE_CORNER * k) as f32;
                let tile = RRect::new_rect_xy(at, round, round);
                canvas.draw_rrect(tile, &fill(ui.fg(wash::CHOSEN)));
            }
            let pen = (canvas, ui, fonts);
            mark.draw(pen, at, TITLE_ICON * k, Tone::SECOND, k);
            x += (BADGE + TITLE_GAP) * k;
        }
        let high = style.size * LEADING * k;
        let mut top = cy - title_high(style, name.len(), state.len()) / 2.0 * k;
        let words = fonts.at(style, k);
        for line in &name {
            let ink = ui.ink(Tone::FULL);
            fitted(canvas, &words, line, x, top + high / 2.0, ink, end - x);
            top += high;
        }
        top += STATE_GAP * k;
        let (small, ink) = (Type::CAPTION, ui.ink(Tone::SECOND));
        let pitch = match state.len() {
            0 => return,
            1 => small.size * LEADING * k,
            _ => small.size * STATE_PITCH * k,
        };
        if let Some(on) = self.online {
            dot(canvas, ui, x, top + pitch / 2.0, on, k);
            x += (DOT + space::MARK_GAP) * k;
        }
        // A state that is longer than its line is cut, not left out: the dot before it has no other words.
        let fits = !drawn_facts(fonts, &self.state, small, end - x, k).is_empty();
        if state.len() == 1 && fits {
            let at = (x, top + pitch / 2.0);
            draw_facts(canvas, fonts, &self.state, small, ink, at, end - x, k);
            return;
        }
        for line in &state {
            let words = fonts.at(small, k);
            fitted(canvas, &words, line, x, top + pitch / 2.0, ink, end - x);
            top += pitch;
        }
    }
}
