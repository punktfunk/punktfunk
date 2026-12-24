//! The line over a list, beside [`crate::widgets::blurb`] over a [`MenuList`](crate::widgets::MenuList).

use super::*;
use crate::view::kit::Blurb;
use crate::widgets::{blurb, BLURB_GAP};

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

/// The words stand where the other one draws them, however many lines they take and however narrow
/// the screen is, and the rows begin under them.
#[test]
fn a_blurb_stands_as_the_other_one_does() {
    let fonts = crate::theme::test_fonts(&[]);
    for (times, width) in [(1, 1280), (9, 1280), (3, 420)] {
        let words = "Every setting follows the global one until it is set here. ".repeat(times);
        let mut bed = Testbed::new(Hosted::of(Said(words.clone())), &[]);
        bed.surface = skia_safe::surfaces::raster_n32_premul((width, 800)).unwrap();
        bed.rect = Rect::from_ltrb(0.0, 40.0, width as f32, 760.0);
        bed.settle();
        let is = Shot::of(&mut bed);
        let mut other = bed
            .surface
            .new_surface_with_dimensions((width, 800))
            .unwrap();
        let below = blurb(other.canvas(), &bed.ui, &fonts, &words, bed.rect, 1.0);
        let was = Shot::read(&mut other);
        let row = bed.place("row 0");
        assert!(
            (row.top - below.top).abs() <= 0.5,
            "{row:?} under {below:?}"
        );
        // The focus plate's glow reaches into the air under the words.
        let said = Rect::from_ltrb(0.0, 40.0, width as f32, row.top - BLURB_GAP as f32);
        assert!(was.brightest(said) > 40, "nothing is said");
        assert!(is.off(&was, said) <= 5, "{} off", is.off(&was, said));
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
