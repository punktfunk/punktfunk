//! The line over a list.

use super::*;
use crate::theme::Type;
use crate::view::kit::Blurb;
use crate::widgets::{BLURB_GAP, BLURB_TOP};

struct Said(String);

impl ScreenState for Said {
    type Msg = usize;

    fn step(&mut self, _: usize, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        None
    }

    fn title(&self) -> String {
        "Said".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

fn form(words: String) -> Element {
    rsx! {
        Blurb { words }
        List { rows: values(&["Native"; 3]), onpick: send::<usize> }
    }
}

impl Drawn for Said {
    type Props = String;
    const COMPONENT: fn(String) -> Element = form;

    fn props(&self, _: &Ctx) -> String {
        self.0.clone()
    }
}

/// How much of the top of `rect` a line with these words takes, px, with the air round it.
pub(crate) fn blurb_height(ui: &Frame, words: &str, rect: Rect, k: f64) -> f64 {
    let fonts = crate::theme::test_fonts(&[]);
    let (style, w) = (fonts.at(Type::CAPTION, k), column(ui, rect, k).width());
    let lines = style.leading_height(words, ui.ink(crate::theme::Tone::THIRD), w.into());
    lines + (BLURB_TOP + BLURB_GAP) * k
}

/// The words stand on the form column, however many lines they take and however narrow the screen is,
/// and the rows begin under them.
#[test]
fn a_blurb_stands_over_the_rows() {
    for (times, width) in [(1, 1280), (9, 1280), (3, 420)] {
        let words = "Every setting follows the global one until it is set here. ".repeat(times);
        let mut bed = Testbed::new(Hosted::of(Said(words.clone())), &[]);
        bed.surface = skia_safe::surfaces::raster_n32_premul((width, 800)).unwrap();
        bed.rect = Rect::from_ltrb(0.0, 40.0, width as f32, 760.0);
        bed.settle();
        crate::textprobe::begin();
        bed.frames(1);
        let runs = crate::textprobe::end();
        let said = runs.iter().find(|r| r.text.starts_with("Every")).unwrap();
        let col = column(&bed.ui, bed.rect, 1.0);
        assert!((said.x0 - col.left).abs() < 1.0, "{said:?} on {col:?}");
        assert!(said.x1 <= col.right + 1.0, "{said:?} on {col:?}");
        let row = bed.place("row 0").top;
        assert!(said.y0 >= 40.0 + BLURB_TOP as f32 && said.y1 <= row - BLURB_GAP as f32);
        let under = 40.0 + blurb_height(&bed.ui, &words, bed.rect, 1.0) as f32;
        assert!((row - under).abs() <= 0.5, "{row} under {under}");
    }
}

/// A form under a line that may go, and a tray that takes most of the screen from both. Whole
/// pixels at a scale of 1.35, too, at which it is walked.
struct Low(bool);

const LINE: f64 = 100.0;
const LEAST: f64 = 120.0;
const TRAY: f64 = 440.0;

impl ScreenState for Low {
    type Msg = usize;

    fn step(&mut self, _: usize, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        self.0 ^= true;
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        "Low".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

fn low(tray: bool) -> Element {
    rsx! {
        column { fill: true, grow: true, least: 0.0,
            column { height: LINE, yields: true }
            List { rows: values(&["Native"; 9]), least: LEAST, onpick: send::<usize> }
        }
        if tray {
            column { height: TRAY }
        }
    }
}

impl Drawn for Low {
    type Props = bool;
    const COMPONENT: fn(bool) -> Element = low;

    fn props(&self, _: &Ctx) -> bool {
        self.0
    }
}

/// Beside a tray the line goes before the list has less than its least, and it is back with the
/// room. Nothing jumps on the way.
#[test]
fn a_list_keeps_its_least_and_the_line_over_it_goes() {
    // 40 dp less than the line, the tray and the least of the list.
    let make = || {
        let mut bed = Testbed::new(Hosted::of(Low(false)), &[]);
        bed.rect.bottom = (LINE + LEAST + TRAY - 40.0) as f32;
        bed
    };
    let ok = |bed: &mut Testbed<Hosted<Low>>| {
        bed.pad(MenuEvent::Confirm);
        bed.settle();
    };
    let mut bed = make();
    bed.settle();
    assert_eq!(bed.place("row 0").top, LINE as f32);
    ok(&mut bed);
    assert_eq!(bed.place("row 0").top, LINE as f32 - 40.0);
    ok(&mut bed);
    assert_eq!(bed.place("row 0").top, LINE as f32);

    let tray = |bed: &mut Testbed<Hosted<Low>>| {
        bed.with(|s, ctx, fx| s.tell(0, ctx, fx));
    };
    let high = || {
        let mut bed = make();
        bed.rect.bottom = 800.0;
        bed
    };
    Testbed::walk(high, 400, &[tray, tray]);
}
