//! The line under a list whose rows run on under the shell's trays, beside [`widgets::Foot`].

use super::*;
use crate::render::{Look, Painted, Painter};
use crate::theme::Fonts;
use crate::view::kit::{Foot, Keyboard, Typed, Typing};
use crate::widgets::{self, FOOT_DETAIL_H, TRAY_LEAD};

/// Twenty rows, and under them what `words` says of the one with focus. The first is a text field.
#[derive(Clone, PartialEq)]
struct Told {
    words: String,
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

const MARK: &str = "sun";

fn told(shows: Told) -> Element {
    let Told { words, open, waits } = shows;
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
        Foot { words, mark: MARK, under: !open.is_some_and(|t| t.drawn()) }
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

const SAYS: &str = "How many bits a second the host may send. Automatic goes by the network. ";

fn telling(times: usize, open: Option<Typing>, waits: bool) -> Testbed<Hosted<Told>> {
    let words = SAYS.repeat(times);
    let mut bed = Testbed::new(Hosted::of(Told { words, open, waits }), &[]);
    bed.draw_over();
    bed
}

/// The line stands at the foot of the screen, over the tray, with its first word under the rows'
/// labels. The list rests clear of the tray's run-up, a line higher for each more the words take.
#[test]
fn a_foot_stands_as_the_other_one_does() {
    let fonts = crate::theme::test_fonts(&[]);
    for (times, width, k) in [(1, 1280, 1.0), (5, 1280, 1.25), (2, 420, 1.0)] {
        let mut bed = telling(times, None, false);
        bed.surface = skia_safe::surfaces::raster_n32_premul((width, 800)).unwrap();
        (bed.k, bed.rect) = (k, Rect::from_ltrb(0.0, 40.0, width as f32, 760.0));
        bed.settle();
        let is = Shot::of(&mut bed);
        let words = bed.screen.words.clone();
        let other = widgets::Foot {
            detail: Some(&words),
            mark: Some(MARK),
            ..widgets::Foot::default()
        };
        let col = widgets::column(&bed.ui, bed.rect, k);
        let span = (f64::from(col.left) + 16.0 * k, f64::from(col.right));
        let high = other.detail_band(&bed.ui, &fonts, span, k) as f32;
        let band = Rect::from_ltrb(0.0, 760.0 - high, width as f32, 760.0);
        let mut surface = (bed.surface)
            .new_surface_with_dimensions((width, 800))
            .unwrap();
        // The rows run on under the words here, where no tray is drawn over them.
        bed.over = None;
        bed.surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 0.0));
        bed.frames(1);
        bed.surface.draw(
            surface.canvas(),
            (0, 0),
            skia_safe::SamplingOptions::default(),
            None,
        );
        other.paint(
            surface.canvas(),
            &bed.ui,
            &fonts,
            band.round().into(),
            span,
            k,
        );
        let was = Shot::read(&mut surface);
        assert!(high >= (FOOT_DETAIL_H * k) as f32, "{high}");
        assert!(
            is.brightest(band) > 60 && is.off(&was, band) <= 2,
            "{times} at {width}"
        );
        let lead = (TRAY_LEAD * k) as f32;
        let (top, foot) = bed.screen.trays();
        assert!(top == 0.0 && (foot - high - lead).abs() <= 0.5, "{foot}");
        (0..19).for_each(|_| assert!(is_move(bed.go(Down))));
        bed.settle();
        let end = bed.place("row 19").bottom;
        assert!((end - (760.0 - high - lead)).abs() <= 1.0, "{end}");
    }
}

/// With the keyboard up the line stands between the list and the field's row over the keys, on no
/// tray. It goes there and back with the keys.
#[test]
fn a_foot_goes_up_with_the_keyboard() {
    let mut bed = telling(1, None, false);
    bed.rect = Rect::from_wh(1280.0, 720.0);
    bed.settle();
    let open = Typing::digits(&bed.device);
    let ends = bed.screen.trays().1;
    bed.screen.state_mut().open = Some(open);
    bed.frames(6);
    let on_its_way = bed.screen.trays().1;
    assert!(on_its_way > 0.0 && on_its_way < ends, "{on_its_way}");
    bed.settle();
    assert_eq!(bed.screen.trays(), (0.0, 0.0));
    let keys = bed.screen.tree().modal_rect().unwrap();
    let mut stand = bed.screen.tree().stand().into_iter();
    // The line is the last painter before the field's row, that and the plate of the keys.
    let line = stand
        .find(|(.., r, _)| r.height() == FOOT_DETAIL_H as f32)
        .expect("the line")
        .2;
    assert_eq!(
        line.bottom,
        keys.top - (12.0 + widgets::ROW_H as f32 + 12.0)
    );
    bed.screen.state_mut().open = None;
    bed.settle();
    assert_eq!(bed.screen.trays().1, ends);
}

/// Other words are there at once with the room they need. None of their lines comes from under the
/// screen's edge, over the legend there.
#[test]
fn other_words_take_their_place_at_once() {
    let mut bed = telling(1, None, false);
    bed.settle();
    for times in [5, 1] {
        bed.screen.state_mut().words = SAYS.repeat(times);
        bed.frames(1);
        let line = |bed: &mut Testbed<Hosted<Told>>| {
            let mut stand = bed.screen.tree().stand().into_iter();
            stand.find(|s| !s.1.starts_with("row")).map(|s| s.2)
        };
        let at_once = line(&mut bed).expect("the words");
        assert_eq!(at_once.bottom, 800.0, "{times}");
        bed.settle();
        assert_eq!(Some(at_once), line(&mut bed), "{times}");
    }
}

/// The platform's keyboard is told what the field is called and holds, not what its row shows.
#[test]
fn the_platforms_keyboard_is_told_of_the_field() {
    let mut bed = telling(1, None, false);
    bed.device.system_keyboard = true;
    bed.settle();
    assert!(bed.screen.edit_field().is_none());
    bed.screen.state_mut().open = Some(Typing::digits(&bed.device));
    bed.settle();
    let field = bed.screen.edit_field().expect("an open field");
    assert_eq!((&*field.label, &*field.text), ("Bitrate in Mbit/s", "50"));
    assert!(field.digits);
    assert!(
        bed.screen.trays().1 > FOOT_DETAIL_H as f32,
        "no tray of keys"
    );
}

/// A list that waits stands at its row and leaves focus where it is.
#[test]
fn a_list_waits_at_its_row() {
    let mut bed = telling(1, None, true);
    bed.settle();
    assert_eq!(bed.focus().as_deref(), Some(""));
    let last = bed.place("row 19");
    assert!(
        last.bottom < 800.0 && bed.place("row 0").top < 0.0,
        "{last:?}"
    );
    bed.go(Down);
    assert_ne!(bed.focus().as_deref(), Some(""));
}
