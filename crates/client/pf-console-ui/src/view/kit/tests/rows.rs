//! A list that has not all the room, waits for focus, or has its field typed by the platform.

use super::*;
use crate::render::{Look, Painted, Painter};
use crate::theme::Fonts;
use crate::view::kit::{Keyboard, Typed, Typing};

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

/// Twenty rows. The first is a text field.
#[derive(Clone, PartialEq)]
struct Told {
    open: Option<Typing>,
    /// Focus is not to come to the rows, which stand at the last.
    waits: bool,
}

impl ScreenState for Told {
    type Msg = Typed;

    fn step(&mut self, _: Typed, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        None
    }

    fn title(&self) -> String {
        "Told".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

fn told(shows: Told) -> Element {
    let Told { open, waits } = shows;
    let mut rows = values(&["Native"; 20]);
    rows[0].caret = open.is_some();
    rows[0].value = Some("50 Mbit/s".into());
    rsx! {
        if waits {
            paint { height: 40.0, focusable: 14.0, painter: Painted::new(Blank) }
        }
        List {
            rows: rows.clone(),
            at: waits.then_some(19),
            waits,
            under: true,
            typing: open,
            told: ("Bitrate in Mbit/s".to_owned(), "50".to_owned()),
            onpick: |_| {},
            ontyped: send::<Typed>,
        }
        Keyboard { rows, typing: open, ontyped: send::<Typed> }
    }
}

/// It has a size, and draws nothing.
#[derive(PartialEq)]
struct Blank;

impl Painter for Blank {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (400.0, 40.0)
    }

    fn paint(&self, _: &skia_safe::Canvas, _: &Frame, _: &Fonts, _: Rect, _: f64, _: &Look) {}
}

impl Drawn for Told {
    type Props = Told;
    const COMPONENT: fn(Told) -> Element = told;

    fn props(&self, _: &Ctx) -> Told {
        self.clone()
    }
}

fn telling(waits: bool) -> Testbed<Hosted<Told>> {
    let mut bed = Testbed::new(Hosted::of(Told { open: None, waits }), &[]);
    bed.draw_over();
    bed
}

/// The platform's keyboard is told what the field is called and holds, not what its row shows.
#[test]
fn the_platforms_keyboard_is_told_of_the_field() {
    let mut bed = telling(false);
    bed.device.system_keyboard = true;
    bed.settle();
    assert!(bed.screen.edit_field().is_none());
    bed.screen.state_mut().open = Some(Typing::digits(&bed.device));
    bed.settle();
    let field = bed.screen.edit_field().expect("an open field");
    assert_eq!((&*field.label, &*field.text), ("Bitrate in Mbit/s", "50"));
    assert!(field.digits);
    assert!(
        bed.screen.tree().modal_rect().is_none(),
        "no keys of its own"
    );
}

/// A list that waits stands at its row and leaves focus where it is.
#[test]
fn a_list_waits_at_its_row() {
    let mut bed = telling(true);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some(""));
    let last = bed.place("row 19");
    assert!(
        last.bottom <= 800.0 && bed.place("row 0").top < 0.0,
        "{last:?}"
    );
    bed.go(Down);
    assert_ne!(bed.focus().as_deref(), Some(""));
}
