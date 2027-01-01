//! What Home rows looks like: a card with a line for each row, and beside it Home in small, as they
//! leave it.

use super::{Customize, Msg};
use crate::icons;
use crate::render::Tree;
use crate::screens::home::rows::name;
use crate::screens::Ctx;
use crate::theme::space;
use crate::view::kit::{Card, End, Heading, ListPage, Row, SmallRow, SmallRows};
use crate::view::{prelude::*, Drawn};
use pf_client_core::library_layout::{home_rows, HomeRow};
use pf_client_core::menu_nav::MenuDir;

#[component]
pub(crate) fn View(
    rows: Vec<(HomeRow, bool)>,
    /// The one that is picked up.
    held: Option<HomeRow>,
    small: Vec<SmallRow>,
) -> Element {
    let carries = held.is_some();
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            onmove: move |e: Event<MenuDir>| match *e.data() {
                MenuDir::Up if carries => send(Msg::Carry(-1)),
                MenuDir::Down if carries => send(Msg::Carry(1)),
                MenuDir::Up | MenuDir::Down => {}
                way => {
                    e.prevent_default();
                    send(Msg::Set(way == MenuDir::Right));
                }
            },
            onback: move |_| {
                if carries {
                    send(Msg::Hold);
                }
            },
            ListPage {
                aside: (!small.is_empty()).then(|| rsx! {
                    Heading { words: pf_l10n::console::console_home_rows_on() }
                    SmallRows { rows: small }
                }),
                Card {
                    column {
                        fill: true,
                        gap: space::LIST_ROW_GAP,
                        group: Group::Column,
                        recoil: Recoil::Each(Axis::Vertical),
                        // A row that is carried and the one it passes go to their places.
                        moves_children: true,
                        for (row, on) in rows {
                            Row {
                                key: "{row.id()}",
                                id: row.id(),
                                label: name(row),
                                icon: icons::by_name("grip-vertical"),
                                end: End::Switch(on),
                                chosen: held == Some(row),
                                onpick: |()| send(Msg::Hold),
                                onpress: move |()| send(Msg::Flip(row)),
                                onfocus: move |()| send(Msg::On(row)),
                            }
                        }
                    }
                }
            }
        }
    }
}

impl Drawn for Customize {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    /// A line is called by its row, so it keeps its focus as it goes up and down.
    fn props(&self, ctx: &Ctx) -> ViewProps {
        let rows = home_rows(&ctx.settings.library_sections);
        let on = rows[self.at(&rows)].0;
        ViewProps {
            small: self.small.rows(Some(on), ctx),
            held: self.held.then_some(on),
            rows,
        }
    }

    fn on_frame(&self, k: f64, _: &Tree) -> Option<Msg> {
        Some(Msg::Frame(k))
    }
}
