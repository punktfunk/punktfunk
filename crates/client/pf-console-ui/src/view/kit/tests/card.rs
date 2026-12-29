//! Rows in cards on a page, as a pad and a finger go through them.

use super::pieces::at_rest;
use super::*;
use crate::theme::Ink;
use crate::view::kit::{Card, ListPage, Row};

/// So many cards of four rows each. The third row of each is chosen.
#[derive(Default)]
struct Page(usize);

impl ScreenState for Page {
    type Msg = ();

    fn step(&mut self, (): (), _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        None
    }

    fn title(&self) -> String {
        "Page".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

#[component]
fn Cards(cards: usize) -> Element {
    let row = |card: usize, i: usize| {
        rsx! { Row { key: "{i}", id: "{card} {i}", label: "Row", chosen: i == 2, onpick: |()| {} } }
    };
    let card = |card: usize| {
        rsx! { Card { key: "{card}", {(0..4).map(|i| row(card, i))} } }
    };
    rsx! { ListPage { {(0..cards).map(card)} } }
}

impl Drawn for Page {
    type Props = CardsProps;
    const COMPONENT: fn(CardsProps) -> Element = Cards;

    fn props(&self, _: &Ctx) -> CardsProps {
        CardsProps { cards: self.0 }
    }
}

fn cards(n: usize) -> Testbed<Hosted<Page>> {
    let mut bed = Testbed::new(Hosted::of(Page(n)), &[]);
    let paper = crate::palette::palette("paper");
    bed.ui = Frame::new(Ink::of(paper), false, false, 0.0);
    bed.settle();
    bed
}

/// The plate lies on the card, so a row in focus is darker on a pale card than the chosen one.
#[test]
fn a_row_in_focus_is_stronger_than_the_chosen_one() {
    let mut bed = cards(1);
    let [on, chosen, rests] = ["0 0", "0 2", "0 3"].map(|id| bed.place(id));
    assert_eq!(bed.focus().as_deref(), Some("0 0"));
    let mut surface = bed.surface.clone();
    surface.canvas().clear(Color4f::new(1.0, 1.0, 1.0, 1.0));
    bed.frames(1);
    let shot = Shot::read(&mut surface);
    let light = |r: Rect| shot.at(r.center_x(), r.center_y())[1];
    let [on, chosen, rests] = [on, chosen, rests].map(light);
    assert!(on < chosen && chosen < rests, "{on} {chosen} {rests}");
}

/// A step past the last row pushes the rows, and the card stays.
#[test]
fn a_step_past_the_last_row_leaves_the_card() {
    let mut bed = cards(1);
    let [first, last] = ["0 0", "0 3"].map(|id| bed.place(id));
    let inset = space::LIST_INSET as f32;
    let card = Rect::join2(first, last).with_outset((inset, inset));
    for _ in 0..3 {
        bed.go(Down);
    }
    bed.settle();
    let rest = Shot::of(&mut bed);
    assert_eq!(bed.go(Down), Some(MenuPulse::Boundary));
    bed.frames(3);
    let pushed = Shot::of(&mut bed);
    assert!(!rest.same(&pushed, last), "the row is pushed");
    let top = Rect::from_xywh(card.left, card.top, card.width(), inset);
    assert!(rest.brightest(top) > 0 && rest.same(&pushed, top));
}

/// Two cards beside each other, of four rows and of two.
fn beside(high: Option<f64>) -> Element {
    let row = |id: String| rsx! { Row { key: "{id}", id: "{id}", label: "Row", onpick: |()| {} } };
    rsx! {
        row { fill: true,
            Card { id: "one", grow: true, height: high, {(0..4).map(|i| row(format!("a {i}")))} }
            Card { id: "two", grow: true, height: high, {(0..2).map(|i| row(format!("b {i}")))} }
        }
    }
}

/// Cards that share a row's width are as high as the rows of the higher one. In a lower one the rows
/// scroll.
#[test]
fn a_card_is_as_high_as_its_rows_or_scrolls_them() {
    let stands = |of: fn(()) -> Element| {
        let host = at_rest(of, "a 3");
        let all = host.peek().stand();
        ["one", "a 0", "a 3", "two", "b 0"].map(|id| {
            let own = all.iter().filter(|(_, name, ..)| name == id);
            own.map(|(_, _, r, _)| *r).reduce(Rect::join2).expect(id)
        })
    };
    let inset = space::LIST_INSET as f32;
    let [one, first, last, two, _] = stands(|()| beside(None));
    assert_eq!(
        (first.top - one.top, one.bottom - last.bottom),
        (inset, inset)
    );
    assert_eq!((two.top, two.bottom), (one.top, one.bottom));
    let [one, first, last, two, other] = stands(|()| beside(Some(120.0)));
    assert_eq!((one.height(), two.height()), (120.0, 120.0));
    assert!(first.top < one.top && last.bottom <= one.bottom, "{last:?}");
    assert_eq!(other.top - two.top, inset);
}

/// A step goes from card to card, and the page follows the row in focus. A finger on a card drags the
/// page.
#[test]
fn a_page_goes_on_from_one_card_to_the_next() {
    let mut bed = cards(6);
    let from = bed.place("0 1");
    let drag = |bed: &mut Testbed<Hosted<Page>>, kind| bed.point(from.center(), kind);
    drag(&mut bed, PointerKind::PanStart { horizontal: false });
    drag(&mut bed, PointerKind::Pan { dx: 0.0, dy: -90.0 });
    drag(&mut bed, PointerKind::Fling { vx: 0.0, vy: 0.0 });
    bed.settle();
    let to = bed.place("0 1");
    assert_eq!(to.top, from.top - 90.0);
    for i in 1..24 {
        bed.go(Down);
        bed.settle();
        let to = format!("{} {}", i / 4, i % 4);
        assert_eq!(bed.focus(), Some(to.clone()));
        let on = bed.place(&to);
        assert!(on.top > 0.0 && on.bottom < 800.0, "{to} at {on:?}");
    }
}
