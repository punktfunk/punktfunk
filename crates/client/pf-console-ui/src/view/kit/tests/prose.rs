//! A text to read, on a screen of its own.

use super::*;
use crate::theme::{Tone, Type};
use crate::view::kit::{Passage, Prose};
use crate::widgets::TRAY_LEAD;

struct Reader(Vec<Passage>);

impl ScreenState for Reader {
    type Msg = usize;

    fn step(&mut self, _: usize, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        None
    }

    fn title(&self) -> String {
        "Reader".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

fn page(passages: Vec<Passage>) -> Element {
    rsx! { Prose { passages } }
}

impl Drawn for Reader {
    type Props = Vec<Passage>;
    const COMPONENT: fn(Vec<Passage>) -> Element = page;

    fn props(&self, _: &Ctx) -> Vec<Passage> {
        self.0.clone()
    }
}

/// A heading over `lines` lines, each with its number and too long for a narrow screen.
fn text(lines: usize) -> Vec<Passage> {
    let line = |i| format!("{i}: every line of this text says a little more than the last one\n");
    let of = |words: String, style, tone| Passage { words, style, tone };
    vec![
        of("Licence".into(), Type::TITLE, Tone::FULL),
        of(String::new(), Type::BODY, Tone::TEXT),
        of((0..lines).map(line).collect(), Type::FINE, Tone::THIRD),
    ]
}

fn drawn(bed: &mut Testbed<Hosted<Reader>>) -> Vec<Run> {
    crate::textprobe::begin();
    bed.frames(1);
    crate::textprobe::end()
}

/// All of a long text is as high as its lines, and a frame draws the ones that show, however far
/// down it is.
#[test]
fn a_long_text_draws_the_lines_that_show() {
    let mut bed = Testbed::new(Hosted::of(Reader(text(14_000))), &[]);
    let line = Type::FINE.size * 1.45;
    let runs = drawn(&mut bed);
    assert_eq!(runs[0].text, "Licence");
    assert_eq!(runs[1].text, "", "an empty passage is an empty line");
    assert!(runs[2].text.starts_with("0: "));
    assert!((40..60).contains(&runs.len()), "{} drawn", runs.len());
    let margin = bed.ui.edge(1.0) as f32;
    assert!(runs.iter().all(|r| r.x0 == margin));
    // What shows between the two trays less one line, as often as it goes.
    for _ in 0..40 {
        assert!(matches!(bed.go(Right), Some(MenuPulse::Move)));
    }
    bed.settle();
    let runs = drawn(&mut bed);
    let first: f64 = runs[1].text.split(':').next().unwrap().parse().unwrap();
    let passed = 40.0 * (800.0 - 2.0 * TRAY_LEAD - Type::BODY.size * 1.45) - 63.8;
    assert!((first - passed / line).abs() < 2.0, "line {first} on top");
    assert!(runs.len() < 60, "{} drawn", runs.len());
}

/// A new width wraps it anew: every line stays between the margins, and none of the words is lost.
#[test]
fn a_text_wraps_to_the_margins() {
    let mut bed = Testbed::new(Hosted::of(Reader(text(12))), &[]);
    let words = |runs: &[Run]| {
        let all: Vec<_> = runs.iter().map(|r| r.text.trim()).collect();
        all.join(" ")
    };
    let wide = drawn(&mut bed);
    bed.rect = Rect::from_ltrb(0.0, 0.0, 300.0, 800.0);
    let narrow = drawn(&mut bed);
    assert!(narrow.len() > wide.len(), "{} lines", narrow.len());
    assert_eq!(words(&narrow), words(&wide));
    let margin = bed.ui.edge(1.0) as f32;
    let inside = |r: &Run| r.x0 >= margin && r.x1 <= 300.0 - margin + 0.5;
    assert!(narrow.iter().all(inside));
}

#[test]
fn a_text_scrolls_by_the_rules_of_motion() {
    let make = || Testbed::new(Hosted::of(Reader(text(300))), &[]);
    let acts: [fn(&mut Testbed<Hosted<Reader>>); 4] = [
        |bed| _ = bed.go(Down),
        |bed| _ = bed.go(Right),
        |bed| _ = bed.go(Right),
        |bed| _ = bed.go(Up),
    ];
    for ms in [50, 200] {
        Testbed::walk(make, ms, &acts);
    }
}
