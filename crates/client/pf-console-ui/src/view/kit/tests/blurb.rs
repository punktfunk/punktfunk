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
