//! Random edits of a view, and after each one the tree compared with a plain reading of the data
//! the view shows: which nodes there are and in which order, what each one is told, and what it
//! listens for.
//!
//! The virtual DOM hands ids out again and names only the topmost node it removes, so a stale id
//! shows itself only after many edits of nested, keyed lists. After each edit comes an input, which
//! must find no node that is gone, and a listener is called, which must reach the component that
//! shows its data. Now and then the tree is drawn, and laid out as a new tree of that data is.
//!
//! A failure names its seed and its edit.

use super::super::prelude::*;
use super::super::Host;
use super::FONTS;
use crate::pointer::{Pointer, PointerKind};
use crate::render::{self, Fire, Painter, Tree};
use crate::theme::{Fonts, Frame, Tone};
use dioxus_elements::events;
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use skia_safe::{Canvas, Rect};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Column,
    /// Words, what it holds, and more words while it is dim.
    Row,
    /// What it holds, and a node that always stands under it.
    Scroll,
    Text,
    Paint,
    /// What it holds, in no node of its own.
    Loose,
    Nothing,
}

const SHAPES: [Shape; 7] = [
    Shape::Column,
    Shape::Row,
    Shape::Scroll,
    Shape::Text,
    Shape::Paint,
    Shape::Loose,
    Shape::Nothing,
];

/// The events a [`Bit`] can listen for, in the order of [`Bit::hears`].
const HEARS: [&str; 4] = ["activate", "focus", "move", "pointer"];

/// The component of the [`Bit`] with this key heard something, and whether that activated it.
type Msg = (u32, bool);

/// One component of the view and those in it.
#[derive(Clone, Debug, PartialEq)]
struct Bit {
    key: u32,
    shape: Shape,
    words: String,
    /// Width, height, gap and padding.
    lengths: [Option<i64>; 4],
    focusable: Option<f64>,
    label: Option<String>,
    group: Option<Group>,
    dim: bool,
    grow: bool,
    center: bool,
    autofocus: bool,
    hears: [bool; 4],
    /// How often it was activated. Its component starts from this and then counts by itself.
    hits: u32,
    holds: Vec<Bit>,
}

impl Bit {
    /// Those in it that its shape shows.
    fn shown(&self) -> &[Bit] {
        match self.shape {
            Shape::Text | Shape::Paint | Shape::Nothing => &[],
            _ => &self.holds,
        }
    }
}

/// As large as its data says.
#[derive(PartialEq)]
struct Dot(usize);

impl Painter for Dot {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (self.0 as f32, 10.0)
    }

    fn paint(&self, _: &Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &render::Look) {}
}

#[component]
fn Page(holds: Vec<Bit>) -> Element {
    rsx! {
        column { grow: true,
            for bit in holds {
                Shows { key: "{bit.key}", bit }
            }
        }
    }
}

#[component]
fn Shows(bit: Bit) -> Element {
    let mut hits = use_signal(|| bit.hits);
    let (key, [width, height, gap, padding]) = (bit.key, bit.lengths);
    let mut hears = Vec::new();
    if bit.hears[0] {
        hears.push(events::onactivate(move |_| {
            hits += 1;
            send((key, true));
        }));
    }
    if bit.hears[1] {
        hears.push(events::onfocus(move |_| send((key, false))));
    }
    if bit.hears[2] {
        hears.push(events::onmove(move |_| send((key, false))));
    }
    if bit.hears[3] {
        hears.push(events::onpointer(move |_| send((key, false))));
    }
    let tone = if bit.dim { Tone::THIRD } else { Tone::TEXT };
    let Bit {
        focusable,
        label,
        group,
        grow,
        center,
        autofocus,
        ..
    } = bit;
    let holds = bit.holds.into_iter();
    match bit.shape {
        Shape::Column => rsx! {
            column {
                id: "{key}", width, height, gap, padding, grow, center, focusable, autofocus,
                label, group,
                ..hears,
                for bit in holds {
                    Shows { key: "{bit.key}", bit }
                }
            }
        },
        Shape::Row => rsx! {
            row {
                id: "{key}", width, height, gap, padding, grow, center, focusable, autofocus,
                label, group,
                ..hears,
                text { tone, "{hits} {bit.words}" }
                for bit in holds {
                    Shows { key: "{bit.key}", bit }
                }
                if bit.dim {
                    text { "Dim" }
                }
            }
        },
        Shape::Scroll => rsx! {
            scroll { width, height, gap, grow, center,
                for bit in holds {
                    Shows { key: "{bit.key}", bit }
                }
                row { height: 5 }
            }
        },
        Shape::Text => rsx! {
            text { width, grow, tone, "{hits} {bit.words}" }
        },
        Shape::Paint => rsx! {
            paint {
                painter: render::Painted::new(Dot(bit.words.len())),
                id: "{key}", width, height, grow, focusable, autofocus, label,
                ..hears,
            }
        },
        Shape::Loose => rsx! {
            for bit in holds {
                Shows { key: "{bit.key}", bit }
            }
            if bit.dim {
                text { "Dim" }
            }
        },
        Shape::Nothing => rsx! {},
    }
}

/// Says what the tree holds for `bit`, as [`crate::render::Tree::described`] says it.
fn tell(bit: &Bit, deep: usize, to: &mut String) {
    let words = |to: &mut String, deep: usize, words: &str, width, grow, dim| {
        let dim = if dim { " dim" } else { "" };
        write!(to, "{:deep$}text{dim}", "").unwrap();
        told_lengths(to, [width, None, None, None]);
        let grow = if grow { " grow" } else { "" };
        writeln!(to, "{grow}\n{:deep$} {words:?}{dim}", "").unwrap();
    };
    let said = format!("{} {}", bit.hits, bit.words);
    let [width, height, gap, padding] = bit.lengths;
    let (tag, lengths) = match bit.shape {
        Shape::Column => ("column", [width, height, gap, padding]),
        Shape::Row => ("row", [width, height, gap, padding]),
        Shape::Scroll => ("scroll", [width, height, gap, None]),
        Shape::Paint => ("paint", [width, height, None, None]),
        Shape::Text => return words(to, deep, &said, width, bit.grow, bit.dim),
        Shape::Loose => {
            bit.holds.iter().for_each(|b| tell(b, deep, to));
            if bit.dim {
                words(to, deep, "Dim", None, false, false);
            }
            return;
        }
        Shape::Nothing => return,
    };
    let (paint, scroll) = (bit.shape == Shape::Paint, bit.shape == Shape::Scroll);
    write!(to, "{:deep$}{tag}", "").unwrap();
    told_lengths(to, lengths);
    for (on, what) in [(bit.grow, " grow"), (bit.center && !paint, " center")] {
        to.push_str(if on { what } else { "" });
    }
    if !scroll {
        write!(to, " #{}", bit.key).unwrap();
        if let Some(corner) = bit.focusable {
            write!(to, " focusable={corner}").unwrap();
        }
        to.push_str(if bit.autofocus { " autofocus" } else { "" });
        if let Some(label) = &bit.label {
            write!(to, " label={label}").unwrap();
        }
        if let Some(group) = bit.group.filter(|_| !paint) {
            write!(to, " {group:?}").unwrap();
        }
        for (what, _) in HEARS.iter().zip(bit.hears).filter(|(_, on)| *on) {
            write!(to, " on{what}").unwrap();
        }
    }
    to.push('\n');
    if paint {
        return;
    }
    if bit.shape == Shape::Row {
        words(to, deep + 1, &said, None, false, bit.dim);
    }
    bit.holds.iter().for_each(|b| tell(b, deep + 1, to));
    match bit.shape {
        Shape::Row if bit.dim => words(to, deep + 1, "Dim", None, false, false),
        Shape::Scroll => writeln!(to, "{:deep$} row height=5", "").unwrap(),
        _ => {}
    }
}

fn told_lengths(to: &mut String, lengths: [Option<i64>; 4]) {
    for (name, v) in ["width", "height", "gap", "padding"].iter().zip(lengths) {
        if let Some(v) = v {
            write!(to, " {name}={v}").unwrap();
        }
    }
}

/// The run a panic came from.
struct Run {
    seed: u32,
    edit: usize,
}

impl Drop for Run {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("seed {}, edit {}", self.seed, self.edit);
        }
    }
}

/// Numbers that look random, and the next key.
struct Rolls {
    state: u32,
    key: u32,
}

impl Rolls {
    fn roll(&mut self, n: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 17;
        self.state ^= self.state << 5;
        self.state as usize % n
    }

    fn maybe<T>(&mut self, v: impl FnOnce(&mut Rolls) -> T) -> Option<T> {
        (self.roll(2) == 0).then(|| v(self))
    }

    fn words(&mut self) -> String {
        ["", "a", "bee", "a few more words"][self.roll(4)].to_owned()
    }

    /// Changes one thing it is told or listens for.
    fn change(&mut self, bit: &mut Bit) {
        match self.roll(9) {
            0 => bit.words = self.words(),
            1 | 2 => {
                bit.lengths[self.roll(4)] = self.maybe(|r| [0, 7, 30, 120][r.roll(4)]);
            }
            3 => bit.focusable = self.maybe(|r| r.roll(20) as f64),
            4 => bit.label = self.maybe(Rolls::words),
            5 => {
                let all = [Group::Row, Group::Column, Group::Grid];
                bit.group = self.maybe(|r| all[r.roll(3)]);
            }
            6 => bit.dim = !bit.dim,
            7 => {
                let on = match self.roll(3) {
                    0 => &mut bit.grow,
                    1 => &mut bit.autofocus,
                    _ => &mut bit.center,
                };
                *on = !*on;
            }
            _ => {
                let hears = &mut bit.hears[self.roll(4)];
                *hears = !*hears;
            }
        }
    }

    /// A new one, up to `deep` lists deep.
    fn bit(&mut self, deep: usize) -> Bit {
        self.key += 1;
        let mut bit = Bit {
            key: self.key,
            shape: SHAPES[self.roll(SHAPES.len())],
            words: self.words(),
            lengths: [None; 4],
            focusable: None,
            label: None,
            group: None,
            dim: false,
            grow: false,
            center: false,
            autofocus: false,
            hears: [false; 4],
            hits: 0,
            holds: Vec::new(),
        };
        for _ in 0..self.roll(6) {
            self.change(&mut bit);
        }
        if deep > 0 {
            bit.holds = (0..self.roll(4)).map(|_| self.bit(deep - 1)).collect();
        }
        bit
    }

    /// The list some shown bit of `page` is in, and its place there. An empty page has none.
    fn pick<'a>(&mut self, page: &'a mut Vec<Bit>) -> Option<(&'a mut Vec<Bit>, usize)> {
        fn all(list: &[Bit], at: &mut Vec<usize>, to: &mut Vec<Vec<usize>>) {
            for (i, bit) in list.iter().enumerate() {
                at.push(i);
                to.push(at.clone());
                all(bit.shown(), at, to);
                at.pop();
            }
        }
        let mut places = Vec::new();
        all(page, &mut Vec::new(), &mut places);
        if places.is_empty() {
            return None;
        }
        let place = places.swap_remove(self.roll(places.len()));
        let (last, before) = place.split_last()?;
        let mut list = page;
        for i in before {
            list = &mut list[*i].holds;
        }
        Some((list, *last))
    }

    /// Puts `bit` at some place of some list.
    fn put(&mut self, page: &mut Vec<Bit>, bit: Bit) {
        let within = self.roll(3) > 0;
        let list = match self.pick(page) {
            Some((list, at)) if within => &mut list[at].holds,
            _ => page,
        };
        let at = self.roll(list.len() + 1);
        list.insert(at, bit);
    }

    fn edit(&mut self, page: &mut Vec<Bit>) {
        fn count(list: &[Bit]) -> usize {
            list.iter().map(|b| 1 + count(b.shown())).sum()
        }
        let what = if count(page) > 40 { 2 } else { self.roll(16) };
        if what < 2 {
            let bit = self.bit(2);
            return self.put(page, bit);
        }
        let Some((list, at)) = self.pick(page) else {
            return;
        };
        match what {
            2 => drop(list.remove(at)),
            3 => {
                let bit = list.remove(at);
                self.put(page, bit);
            }
            4 | 5 => {
                let bit = list.remove(at);
                list.insert(self.roll(list.len() + 1), bit);
            }
            6 => {
                for i in (1..list.len()).rev() {
                    list.swap(i, self.roll(i + 1));
                }
            }
            7 => list[at].shape = SHAPES[self.roll(SHAPES.len())],
            _ => (0..3).for_each(|_| self.change(&mut list[at])),
        }
    }

    /// What a person does next, on a page whose last key is [`Self::key`].
    fn input(&mut self, tree: &mut Tree, fire: Fire) {
        let dir = [MenuDir::Up, MenuDir::Down, MenuDir::Left, MenuDir::Right][self.roll(4)];
        let menu = match self.roll(16) {
            0..=4 => MenuEvent::Move(dir),
            5 => MenuEvent::Confirm,
            6 => MenuEvent::JumpForward,
            7 => {
                let key = self.roll(self.key as usize + 1);
                tree.focus_on(&key.to_string(), fire);
                return;
            }
            8 => return tree.leave(fire),
            _ => return self.point(tree, fire),
        };
        tree.menu(menu, fire);
    }

    fn point(&mut self, tree: &mut Tree, fire: Fire) {
        let kind = match self.roll(7) {
            0 | 1 => PointerKind::Press,
            2 => PointerKind::Move,
            3 => PointerKind::Release,
            4 => PointerKind::Scroll { up: false },
            5 => PointerKind::PanStart { horizontal: false },
            _ => PointerKind::Pan { dx: 0.0, dy: -30.0 },
        };
        let (x, y) = (self.roll(200) as f64, self.roll(300) as f64);
        let p = Pointer { x, y, kind };
        match kind {
            PointerKind::PanStart { .. } | PointerKind::Pan { .. } => tree.pan(p, fire),
            _ => tree.pointer(p, fire),
        };
    }
}

/// Counts what was activated, as the components did for themselves.
fn count(page: &mut [Bit], sent: &[Msg]) {
    for bit in page {
        bit.hits += sent.iter().filter(|m| **m == (bit.key, true)).count() as u32;
        count(&mut bit.holds, sent);
    }
}

fn compare(host: &mut Host<PageProps>, page: &[Bit], when: &str) {
    let mut wanted = "column\n column grow\n".to_owned();
    page.iter().for_each(|b| tell(b, 2, &mut wanted));
    let told = host.tree().described();
    assert!(
        told == wanted,
        "{when}\nthe tree:\n{told}\nthe data:\n{wanted}"
    );
}

/// A frame of the view, and where each node is in it.
fn laid(host: &mut Host<PageProps>, page: &[Bit]) -> Vec<Rect> {
    let mut surface = skia_safe::surfaces::raster_n32_premul((400, 300)).unwrap();
    let (canvas, ui, rect) = (
        surface.canvas(),
        Frame::default(),
        Rect::from_wh(400.0, 300.0),
    );
    let props = PageProps {
        holds: page.to_vec(),
    };
    let (first, step) = (props.clone(), |_: &mut Host<_>, _: Msg| props.clone());
    FONTS.with(|fonts| {
        Host::frame(host, |h| h, first, canvas, &ui, fonts, rect, 1.0, 0.1, step);
    });
    host.tree().rects()
}

/// The runs, each from one seed.
const SEEDS: std::ops::RangeInclusive<u32> = 1..=10;

#[test]
fn ten_thousand_random_edits_leave_the_tree_as_the_data_says() {
    const EDITS: usize = 1_000;
    let started = std::time::Instant::now();
    for seed in SEEDS {
        let mut run = Run { seed, edit: 0 };
        let mut rolls = Rolls {
            state: seed.wrapping_mul(0x9E37_79B9),
            key: 0,
        };
        let (mut host, mut page) = (Host::new(Page), Vec::new());
        for edit in 0..EDITS {
            run.edit = edit;
            // One change on its own, or a few that come together.
            for _ in 0..=rolls.roll(4).saturating_sub(1) {
                rolls.edit(&mut page);
            }
            let props = PageProps {
                holds: page.clone(),
            };
            host.show(props.clone());
            compare(&mut host, &page, "an edit");

            let mut sent: Vec<Msg> = host.input(|tree, fire| rolls.input(tree, fire)).1;
            if let Some((list, at)) = rolls.pick(&mut page) {
                let (key, hears) = (list[at].key, list[at].hears[0]);
                let name = host.tree().name_of(&key.to_string());
                if let Some(name) = name.filter(|_| hears) {
                    let act = render::Event::Activate;
                    let called: Vec<Msg> = host.input(|_, fire| fire(name, act)).1;
                    assert_eq!(called, [(key, true)], "the listener of another component");
                    sent.extend(called);
                }
            }
            count(&mut page, &sent);
            host.show(props);
            compare(&mut host, &page, "components that ran by themselves");
            if edit % 25 == 0 {
                let (old, new) = (laid(&mut host, &page), laid(&mut Host::new(Page), &page));
                assert_eq!(old, new, "the layout");
            }
        }
    }
    let per_second = (SEEDS.count() * EDITS) as f64 / started.elapsed().as_secs_f64();
    println!("{per_second:.0} edits a second");
}
