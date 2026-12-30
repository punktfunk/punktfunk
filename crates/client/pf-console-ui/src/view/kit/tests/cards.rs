//! The rows a page makes of data, and a sheet that asks, as a pad meets them.

use super::*;
use crate::view::kit::{Choices, RowCards};

/// What was asked for, in the order it was. `asks` is the sheet instead of the cards.
#[derive(Default)]
struct Page {
    did: Vec<String>,
    asks: bool,
}

fn did(what: impl Into<String>) {
    send(what.into());
}

fn rows() -> Vec<RowSpec> {
    vec![
        RowSpec::choice("Codec", "HEVC").with_header("Video"),
        RowSpec::toggle("HDR", true).locked("This screen has none"),
        RowSpec::action("Reset", true).with_header("More"),
    ]
}

#[component]
fn Shown(asks: bool) -> Element {
    if asks {
        return rsx! {
            Choices {
                title: "Reset?", words: "It cannot be undone.", rows: rows(),
                onpick: |i: usize| did(format!("pick {i}")),
                onclose: |()| did("close"),
            }
        };
    }
    rsx! {
        RowCards {
            rows: rows(),
            onpick: |i: usize| did(format!("pick {i}")),
            onadjust: |(i, by): (usize, i32)| did(format!("{i} by {by}")),
        }
    }
}

impl ScreenState for Page {
    type Msg = String;

    fn step(&mut self, msg: String, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        self.did.push(msg);
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        "Page".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        Vec::new()
    }
}

impl Drawn for Page {
    type Props = ShownProps;
    const COMPONENT: fn(ShownProps) -> Element = Shown;

    fn props(&self, _: &Ctx) -> ShownProps {
        ShownProps { asks: self.asks }
    }
}

fn page(asks: bool) -> Testbed<Hosted<Page>> {
    let page = Page {
        asks,
        ..Page::default()
    };
    let mut bed = Testbed::new(Hosted::of(page), &[]);
    bed.settle();
    bed
}

/// Focus goes from card to card and finds the row that is off, so that the page can say why. A step
/// aside changes a value and nothing else.
#[test]
fn focus_finds_every_row_of_every_card() {
    let mut bed = page(false);
    assert_eq!(bed.spoken().as_deref(), Some("Codec, HEVC"));
    bed.go(Right);
    bed.go(Down);
    let off = bed.spoken().unwrap();
    assert!(off.ends_with("This screen has none"), "{off}");
    bed.go(Down);
    bed.go(Right);
    bed.pad(MenuEvent::Confirm);
    assert_eq!(bed.screen.did, ["0 by 1", "pick 2"]);
}

/// Each answer is a row. Back is none of them.
#[test]
fn back_leaves_a_question_without_an_answer() {
    let mut bed = page(true);
    bed.pad(MenuEvent::Confirm);
    bed.pad(MenuEvent::Back);
    assert_eq!(bed.screen.did, ["pick 0", "close"]);
}
