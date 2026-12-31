//! How far in a sheet holds what is on it: as far on every side.

use super::bar::{console, draw, home};
use super::whole_rows::{in_tree, pushed, rest, to_the_end, Opened, LISTS};
use super::*;
use crate::screens::add_host::AddHost;
use crate::testbed::insets;
use crate::theme::space::{CARD_INSET, LIST_INSET};
use pf_client_core::trust::AddrRow;

/// Where the padding is judged: px, and the scale where the shell does not choose it.
const SIZES: [((i32, i32), Option<f64>); 2] = [((1280, 800), None), ((780, 1688), Some(2.0))];

/// The menu of an address in the form of a host that lists them.
pub(super) fn address(d: &Dump, n: usize) -> Opened {
    let addr = |i: usize| AddrRow {
        addr: format!("10.0.0.{}", 7 + i),
        port: 9777,
        in_use: i == 0,
        added: i > 0,
    };
    let host = HostRow {
        id: Some("id-1".into()),
        keep_addr: true,
        addrs: (0..3).map(addr).collect(),
        ..HostRow::fixture("aa", "Desk")
    };
    let edit = AddHost::edit(&host);
    let (mut s, console) = pushed(d, n, |_| Screen::AddHost(Hosted::of(edit)));
    console.set_hosts(vec![host]);
    rest(&mut s, d);
    for _ in 0..2 {
        s.handle_menu(MenuEvent::Move(MenuDir::Down));
    }
    s.handle_menu(MenuEvent::Confirm);
    (s, console)
}

/// A sheet's rows are [`LIST_INSET`] in on every side they are at. A title and a legend stand
/// [`CARD_INSET`] in, on the edge of the words that those rows hold: so a sheet with a title and no
/// legend has the wider space at its top. A list of actions has no title: it starts on the heading of a
/// group, with the air that every heading has. A row's corner nests in the sheet's.
#[test]
fn a_sheet_holds_what_is_on_it_as_far_in_on_every_side() {
    let mut off = Vec::new();
    for (size, k) in SIZES {
        let d = Dump::probe(size, k);
        let k = d.k() as f32;
        for (name, open) in LISTS.into_iter().chain([("an address", address as _)]) {
            let (mut s, _console) = open(&d.unseen(), 3);
            rest(&mut s, &d.unseen());
            // A list that is longer than its sheet runs on under the title and the legend.
            let mut at = |dir| {
                to_the_end(&mut s, &d.unseen(), dir);
                let mut surface = d.surface();
                draw(&mut s, &d, &mut surface, 1);
                let (card, corner, plate, mut rows) = in_tree(&s, |t| {
                    let (card, corner) = t.modal_rect().zip(t.modal_corner()).expect("a sheet");
                    (
                        card,
                        corner,
                        t.plate_rect().expect("the plate").1,
                        t.reached(),
                    )
                });
                rows.retain(|r| r.top >= card.top && r.bottom <= card.bottom);
                // Nearer to the edge than the rows is only the page, through the glass.
                let rim = LIST_INSET * d.k();
                let ink = insets(&mut surface, card, &rows, rim).map(|v| v / k);
                (ink, corner as f32 - plate / k)
            };
            let ([left, top, right, _], nests) = at(MenuDir::Up);
            let ([.., foot], _) = at(MenuDir::Down);
            let near = |v: f32, to: f64| (v - to as f32).abs() <= 1.0;
            let rows = |v| near(v, LIST_INSET);
            let titled = |v| rows(v) || near(v, CARD_INSET);
            let ends = titled(foot) && (titled(top) || name.starts_with("the actions"));
            if !(ends && rows(left) && rows(right) && rows(nests)) {
                off.push(format!(
                    "{name} at {size:?}: {left} {top} {right} {foot}, nests at {nests}"
                ));
            }
        }
    }
    assert!(
        off.is_empty(),
        "left, top, right, foot:\n{}",
        off.join("\n")
    );
}

/// A console on Home in a side of a split window that nobody plays on.
fn nobody(_: &Dump, _: usize) -> Opened {
    use pf_client_core::sides::{Sides, Who};
    let (mut s, console) = console(home(), 4);
    let mut sides = Sides::new(4);
    let right = sides.open(Who::Pad(2)).expect("room for a second side");
    sides.gone(2);
    s.set_sides(&sides, right, |_| None);
    (s, console)
}

/// Each sheet of the shell as it opens, for a look. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_sheets() {
    let d = Dump::from_env((1280, 800));
    let more = [("an address", address as _), ("nobody", nobody as _)];
    for (name, open) in LISTS.into_iter().chain(more) {
        let (mut s, _console) = open(&d.unseen(), 3);
        rest(&mut s, &d.unseen());
        let mut surface = d.surface();
        draw(&mut s, &d, &mut surface, 1);
        d.save(&mut surface, &name.replace([' ', '\''], "-"));
    }
}
